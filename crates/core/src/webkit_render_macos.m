/*
 * webkit_render_macos.m — WebKit rendering helpers for macOS.
 *
 * Uses WKWebView (WebKit.framework) for both PDF and PNG output.
 * Compiled by the cc crate when the target is macOS.
 *
 * PDF:  WKWebView -printOperationWithPrintInfo: → NSPrintOperation
 * PNG:  WKWebView -takeSnapshotWithConfiguration:completionHandler:
 *
 * Requires macOS 11.0+ (Big Sur) for the PDF API.
 */

#import <WebKit/WebKit.h>
#import <AppKit/AppKit.h>
#include <stdlib.h>
#include <string.h>
#include "webkit_render.h"

/* ── Thread-local error buffer ───────────────────────────────────────────── */

static _Thread_local char wk_err_buf[2048] = {0};

const char *wk_last_error(void) {
    return wk_err_buf;
}

void wk_free(void *ptr) {
    free(ptr);
}

/* AppKit ends the process when another thread uses it.  The binaries never
 * do; a program that uses the library may. */
static BOOL on_main_thread(void) {
    if (NSThread.isMainThread) return YES;
    snprintf(wk_err_buf, sizeof(wk_err_buf),
             "on macOS, WebKit has to be called from the main thread");
    return NO;
}

/* ── Navigation delegate ─────────────────────────────────────────────────── */

@interface WKRenderDelegate : NSObject <WKNavigationDelegate>
@property (atomic) BOOL loadDone;
@property (atomic) BOOL loadFailed;
@property (atomic, strong) NSError *loadError;
@end

@implementation WKRenderDelegate
{
    /* Make ivars package-visible so spin_runloop_until can
     * take a pointer to them from the same translation unit. */
    @public BOOL _loadDone;
    @public BOOL _loadFailed;
}

- (void)webView:(WKWebView *)webView
    didFinishNavigation:(WKNavigation *)navigation {
    self.loadDone = YES;
}

- (void)webView:(WKWebView *)webView
    didFailNavigation:(WKNavigation *)navigation
            withError:(NSError *)error {
    self.loadError = error;
    self.loadFailed = YES;
    self.loadDone = YES;
}

- (void)webView:(WKWebView *)webView
    didFailProvisionalNavigation:(WKNavigation *)navigation
                       withError:(NSError *)error {
    self.loadError = error;
    self.loadFailed = YES;
    self.loadDone = YES;
}

@end

/* ── Run-loop helper ─────────────────────────────────────────────────────── */

static void spin_runloop_until(BOOL *flag, NSTimeInterval timeout) {
    NSDate *deadline = [NSDate dateWithTimeIntervalSinceNow:timeout];
    while (!(*flag) && [deadline timeIntervalSinceNow] > 0) {
        [[NSRunLoop currentRunLoop]
            runMode:NSDefaultRunLoopMode
         beforeDate:[NSDate dateWithTimeIntervalSinceNow:0.05]];
    }
}

/* ── URL helper ──────────────────────────────────────────────────────────── */

static NSURL *url_from_c_string(const char *url) {
    NSString *str = [NSString stringWithUTF8String:url];
    if ([str hasPrefix:@"http://"] || [str hasPrefix:@"https://"] ||
        [str hasPrefix:@"file://"]) {
        return [NSURL URLWithString:str];
    }
    /* Bare file path → file:// URL. */
    return [NSURL fileURLWithPath:str];
}

/* ── Web view configuration ──────────────────────────────────────────────── */

static WKWebViewConfiguration *new_configuration(int enable_javascript) {
    WKWebViewConfiguration *config = [[WKWebViewConfiguration alloc] init];
    if (@available(macOS 11.0, *)) {
        config.defaultWebpagePreferences.allowsContentJavaScript =
            enable_javascript != 0;
    } else {
        config.preferences.javaScriptEnabled = enable_javascript != 0;
    }
    return config;
}

/* ── Run a script of ours and wait for it ────────────────────────────────── */

static int run_script(WKWebView *webView, NSString *script) {
    __block BOOL done = NO;
    __block NSError *failure = nil;
    [webView evaluateJavaScript:[script stringByAppendingString:@"; true"]
              completionHandler:^(id result, NSError *error) {
        failure = error;
        done = YES;
    }];
    spin_runloop_until(&done, 60.0);
    if (!done || failure) {
        snprintf(wk_err_buf, sizeof(wk_err_buf),
                 "could not prepare the page for printing: %s",
                 failure.localizedDescription.UTF8String ?: "timed out");
        return WK_ERR_RENDER;
    }
    return WK_OK;
}

/* ── Load a URL into a WKWebView and wait for it to finish ───────────────  */

static int load_url(WKWebView *webView, WKRenderDelegate *delegate,
                    const char *url, int js_delay_ms) {
    NSURL *nsUrl = url_from_c_string(url);
    if (!nsUrl) {
        snprintf(wk_err_buf, sizeof(wk_err_buf), "invalid URL: %s", url);
        return WK_ERR_LOAD;
    }

    [webView loadRequest:[NSURLRequest requestWithURL:nsUrl]];

    /* Wait up to 60 s for load to complete. */
    spin_runloop_until(&delegate->_loadDone, 60.0);

    if (!delegate.loadDone) {
        snprintf(wk_err_buf, sizeof(wk_err_buf),
                 "page load timed out after 60 s: %s", url);
        return WK_ERR_LOAD;
    }
    if (delegate.loadFailed) {
        snprintf(wk_err_buf, sizeof(wk_err_buf), "page load failed: %s",
                 delegate.loadError.localizedDescription.UTF8String
                     ?: "unknown error");
        return WK_ERR_LOAD;
    }

    /* JavaScript delay: pump the run loop so timers / async scripts fire. */
    if (js_delay_ms > 0) {
        NSDate *end = [NSDate dateWithTimeIntervalSinceNow:js_delay_ms / 1000.0];
        while ([end timeIntervalSinceNow] > 0) {
            [[NSRunLoop currentRunLoop]
                runMode:NSDefaultRunLoopMode
             beforeDate:[NSDate dateWithTimeIntervalSinceNow:0.05]];
        }
    }

    return WK_OK;
}

/* ── Print delegate ──────────────────────────────────────────────────────── */

@interface WKPrintDelegate : NSObject
@end

@implementation WKPrintDelegate
{
    @public BOOL _printDone;
    @public BOOL _printSucceeded;
}

- (void)printOperationDidRun:(NSPrintOperation *)operation
                     success:(BOOL)success
                 contextInfo:(void *)contextInfo {
    _printSucceeded = success;
    _printDone = YES;
}

@end

/* ═══════════════════════════════════════════════════════════════════════════
 * wk_render_pdf — HTML → PDF via WKWebView's NSPrintOperation
 *
 * Printing splits the document into pages of the paper's size.  The other API,
 * createPDFWithConfiguration, exports the view as one page however tall it is.
 *
 * -[NSPrintOperation runOperation] would block the run loop that WebKit needs
 * to lay out the pages.  runOperationModalForWindow does not.
 * ═══════════════════════════════════════════════════════════════════════════ */

/* WebKit prints 1 CSS px as 0.8 pt, where Chromium prints 0.75 pt (1/96 inch).
 * Neither NSPrintInfo.scalingFactor nor WKWebView.pageZoom puts that right:
 * the page breaks do not take the first into account, so that AppKit cuts
 * through lines, and WebKit ignores the second when it prints. */
static const CGFloat kPxPerPt = 1.25;

int wk_render_pdf(const char *url, const WkPdfOptions *opts,
                  unsigned char **out_data, size_t *out_len) {
    @autoreleasepool {
        wk_err_buf[0] = '\0';
        if (!on_main_thread()) return WK_ERR_INIT;

        if (@available(macOS 11.0, *)) {
            /* all good */
        } else {
            snprintf(wk_err_buf, sizeof(wk_err_buf),
                     "macOS 11.0+ (Big Sur) required for WebKit PDF export");
            return WK_ERR_RENDER;
        }

        /* Ensure NSApplication exists (required for WKWebView off-screen). */
        if (NSApp == nil) {
            [NSApplication sharedApplication];
            [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        }

        /* ── Paper ───────────────────────────────────────────────────── */
        const double mm2pt = 72.0 / 25.4;
        NSPrintInfo *info =
            [[NSPrintInfo alloc] initWithDictionary:@{}];
        info.paperSize = NSMakeSize(opts->page_width_mm * mm2pt,
                                    opts->page_height_mm * mm2pt);
        info.topMargin    = opts->margin_top_mm    * mm2pt;
        info.bottomMargin = opts->margin_bottom_mm * mm2pt;
        info.leftMargin   = opts->margin_left_mm   * mm2pt;
        info.rightMargin  = opts->margin_right_mm  * mm2pt;
        info.horizontallyCentered = NO;
        info.verticallyCentered   = NO;

        CGFloat contentW = info.paperSize.width
                           - info.leftMargin - info.rightMargin;
        CGFloat contentH = info.paperSize.height
                           - info.topMargin - info.bottomMargin;
        if (contentW <= 0 || contentH <= 0) {
            snprintf(wk_err_buf, sizeof(wk_err_buf),
                     "the margins leave no room on the page");
            return WK_ERR_RENDER;
        }

        /* On screen the page is as wide as it will be on paper. */
        NSRect frame = NSMakeRect(0, 0, contentW * kPxPerPt,
                                  contentH * kPxPerPt);

        WKWebViewConfiguration *config =
            new_configuration(opts->enable_javascript);
        if (@available(macOS 13.3, *)) {
            config.preferences.shouldPrintBackgrounds =
                opts->print_backgrounds != 0;
        }
        WKWebView *webView = [[WKWebView alloc] initWithFrame:frame
                                                configuration:config];
        if (@available(macOS 11.0, *)) {
            webView.mediaType = opts->print_media_type ? @"print" : @"screen";
        }

        /* Hidden window so the compositing layer is active. */
        NSWindow *window = [[NSWindow alloc]
            initWithContentRect:frame
                      styleMask:NSWindowStyleMaskBorderless
                        backing:NSBackingStoreBuffered
                          defer:NO];
        [window.contentView addSubview:webView];
        webView.frame = window.contentView.bounds;

        WKRenderDelegate *delegate = [[WKRenderDelegate alloc] init];
        webView.navigationDelegate = delegate;

        int rc = load_url(webView, delegate, url, opts->js_delay_ms);
        if (rc != WK_OK) return rc;

        /* What the page's own rules may not change. */
        NSString *css = [NSString stringWithUTF8String:opts->css];
        if (@available(macOS 13.3, *)) {
            /* Not an element, which the page's content security policy could
             * forbid. */
            rc = run_script(webView, [NSString stringWithFormat:
                @"{ const sheet = new CSSStyleSheet(); sheet.replaceSync('%@');"
                 " document.adoptedStyleSheets ="
                 " [...document.adoptedStyleSheets, sheet] }", css]);
        } else {
            /* There is no shouldPrintBackgrounds either. */
            if (opts->print_backgrounds) {
                css = [css stringByAppendingString:
                    @" :root { -webkit-print-color-adjust: exact }"];
            }
            rc = run_script(webView, [NSString stringWithFormat:
                @"{ const style = document.createElement('style');"
                 " style.textContent = '%@';"
                 " document.documentElement.appendChild(style) }", css]);
        }
        if (rc != WK_OK) return rc;

        /* ── Print to a file ─────────────────────────────────────────── */
        NSURL *file = [[NSURL fileURLWithPath:NSTemporaryDirectory()]
            URLByAppendingPathComponent:
                [NSString stringWithFormat:@"wkhtmltopdf-%@.pdf",
                                           NSUUID.UUID.UUIDString]];
        info.jobDisposition = NSPrintSaveJob;
        info.dictionary[NSPrintJobSavingURL] = file;

        WKPrintDelegate *printDelegate = [[WKPrintDelegate alloc] init];
        if (@available(macOS 11.0, *)) {
            NSPrintOperation *operation =
                [webView printOperationWithPrintInfo:info];
            operation.showsPrintPanel    = NO;
            operation.showsProgressPanel = NO;
            operation.jobTitle = webView.title;
            /* WebKit leaves it empty, and AppKit prints nothing then. */
            operation.view.frame = webView.bounds;
            [operation runOperationModalForWindow:window
                                         delegate:printDelegate
                                   didRunSelector:@selector
                                   (printOperationDidRun:success:contextInfo:)
                                      contextInfo:NULL];
        }

        spin_runloop_until(&printDelegate->_printDone, 120.0);

        NSData *pdfData = [NSData dataWithContentsOfURL:file];
        [NSFileManager.defaultManager removeItemAtURL:file error:nil];

        if (!printDelegate->_printDone) {
            snprintf(wk_err_buf, sizeof(wk_err_buf),
                     "printing timed out after 120 s");
            return WK_ERR_RENDER;
        }
        if (!printDelegate->_printSucceeded || pdfData.length < 4) {
            snprintf(wk_err_buf, sizeof(wk_err_buf),
                     "WebKit could not print the page");
            return WK_ERR_RENDER;
        }

        *out_len  = pdfData.length;
        *out_data = (unsigned char *)malloc(*out_len);
        if (!*out_data) {
            snprintf(wk_err_buf, sizeof(wk_err_buf),
                     "memory allocation failed (%zu bytes)", *out_len);
            return WK_ERR_IO;
        }
        memcpy(*out_data, pdfData.bytes, *out_len);

        return WK_OK;
    }
}

/* ═══════════════════════════════════════════════════════════════════════════
 * wk_render_png — HTML → PNG via WKWebView + takeSnapshot
 * ═══════════════════════════════════════════════════════════════════════════ */

int wk_render_png(const char *url,
                  int viewport_width, int viewport_height,
                  int js_delay_ms,
                  int enable_javascript,
                  unsigned char **out_data, size_t *out_len) {
    @autoreleasepool {
        wk_err_buf[0] = '\0';
        if (!on_main_thread()) return WK_ERR_INIT;

        if (NSApp == nil) {
            [NSApplication sharedApplication];
            [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        }

        CGFloat w = viewport_width  > 0 ? viewport_width  : 1280;
        CGFloat h = viewport_height > 0 ? viewport_height : 960;

        WKWebViewConfiguration *config =
            new_configuration(enable_javascript);
        WKWebView *webView =
            [[WKWebView alloc] initWithFrame:NSMakeRect(0, 0, w, h)
                               configuration:config];

        NSWindow *window = [[NSWindow alloc]
            initWithContentRect:NSMakeRect(0, 0, w, h)
                      styleMask:NSWindowStyleMaskBorderless
                        backing:NSBackingStoreBuffered
                          defer:NO];
        [window.contentView addSubview:webView];
        webView.frame = window.contentView.bounds;

        WKRenderDelegate *delegate = [[WKRenderDelegate alloc] init];
        webView.navigationDelegate = delegate;

        int rc = load_url(webView, delegate, url, js_delay_ms);
        if (rc != WK_OK) return rc;

        /* Take a snapshot. */
        __block NSImage *snapshot  = nil;
        __block NSError *snapError = nil;
        __block BOOL     snapDone  = NO;

        WKSnapshotConfiguration *snapCfg =
            [[WKSnapshotConfiguration alloc] init];
        snapCfg.rect = webView.bounds;

        [webView takeSnapshotWithConfiguration:snapCfg
                             completionHandler:^(NSImage *image,
                                                 NSError *error) {
            snapshot  = image;
            snapError = error;
            snapDone  = YES;
        }];

        spin_runloop_until(&snapDone, 30.0);

        if (!snapDone) {
            snprintf(wk_err_buf, sizeof(wk_err_buf),
                     "snapshot timed out after 30 s");
            return WK_ERR_RENDER;
        }
        if (snapError || !snapshot) {
            snprintf(wk_err_buf, sizeof(wk_err_buf), "snapshot failed: %s",
                     snapError.localizedDescription.UTF8String
                         ?: "unknown error");
            return WK_ERR_RENDER;
        }

        /* Convert NSImage → PNG data. */
        NSData *tiff = [snapshot TIFFRepresentation];
        NSBitmapImageRep *rep =
            [NSBitmapImageRep imageRepWithData:tiff];
        NSData *pngData =
            [rep representationUsingType:NSBitmapImageFileTypePNG
                              properties:@{}];

        if (!pngData || pngData.length == 0) {
            snprintf(wk_err_buf, sizeof(wk_err_buf),
                     "failed to encode snapshot as PNG");
            return WK_ERR_RENDER;
        }

        *out_len  = pngData.length;
        *out_data = (unsigned char *)malloc(*out_len);
        if (!*out_data) {
            snprintf(wk_err_buf, sizeof(wk_err_buf),
                     "memory allocation failed (%zu bytes)", *out_len);
            return WK_ERR_IO;
        }
        memcpy(*out_data, pngData.bytes, *out_len);

        return WK_OK;
    }
}
