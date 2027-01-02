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
#import <Network/Network.h>
#include <objc/message.h>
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

@interface WKRenderDelegate : NSObject <WKNavigationDelegate, WKScriptMessageHandler>
@property (atomic) BOOL loadDone;
/* When that was, as NSProcessInfo.systemUptime says it.  0 before. */
@property (atomic) NSTimeInterval loadedAt;
@property (atomic) BOOL loadFailed;
/* The process that runs the page has ended.  Nothing will happen any more. */
@property (atomic) BOOL crashed;
@property (atomic, strong) NSError *loadError;
/* There is something of the page. */
@property (atomic) BOOL committed;
/* What a server did that wants another password. */
@property (atomic, strong) NSString *loginError;
/* Valid for as long as the page is open. */
@property (atomic) const WkRequests *requests;
/* What the server answered, of HTTP, and for which URL: for the page that is
 * there, and for the one that comes. */
@property (atomic) NSInteger status;
@property (atomic, strong) NSURL *answered;
@property (atomic) NSInteger nextStatus;
@property (atomic, strong) NSURL *nextAnswered;
/* WkAnswer.missing_parts, and the URLs in it. */
@property (atomic, strong) NSMutableString *missingParts;
@property (atomic, strong) NSMutableSet<NSString *> *missingUrls;
/* WebKit says what it loads, except for local files. */
@property (atomic) BOOL knowsLoads;
@end

/* Whether a host may get the cookies and the password. */
static BOOL is_trusted(const WkRequests *requests, NSString *host) {
    host = host.lowercaseString;
    /* Here the address has no brackets, which it has in a URL. */
    if ([host containsString:@":"]) {
        host = [NSString stringWithFormat:@"[%@]", host];
    }
    for (const char *const *own = requests->hosts; *own; own++) {
        NSString *name = @(*own);
        if ([host isEqualToString:name]) return YES;
        if ([name hasPrefix:@"."] &&
            [[@"." stringByAppendingString:host] hasSuffix:name]) {
            return YES;
        }
    }
    return NO;
}

/* Whether a proxy wants another password, or one at all.  WebKit says so in an error
 * when it does not ask the delegate. */
static BOOL is_refused_by_proxy(NSError *error) {
    for (; error; error = error.userInfo[NSUnderlyingErrorKey]) {
        if ([error.domain isEqualToString:NSPOSIXErrorDomain] &&
            error.code == EAUTH) {
            return YES;
        }
    }
    return NO;
}

@implementation WKRenderDelegate
{
    /* Make ivars package-visible so spin_runloop_until can
     * take a pointer to them from the same translation unit. */
    @public BOOL _loadDone;
    @public BOOL _loadFailed;
}

- (instancetype)init {
    self = [super init];
    self.missingParts = [NSMutableString string];
    self.missingUrls  = [NSMutableSet set];
    return self;
}

/* Without the proxy nothing would load. */
- (void)failForProxy {
    const WkProxy *proxy = &self.requests->proxy;
    self.loginError = @(proxy->username ? proxy->refused_password
                                        : proxy->wants_password);
    self.status     = 407;
    self.loadFailed = YES;
    self.loadDone   = YES;
}

- (BOOL)endsAtProxy:(NSError *)error {
    BOOL isRefused = self.requests->proxy.url && is_refused_by_proxy(error);
    if (isRefused) [self failForProxy];
    return isRefused;
}

- (void)addMissing:(NSString *)url
            status:(NSInteger)status
           message:(NSString *)message {
    if (!url || [self.missingUrls containsObject:url]) return;
    [self.missingUrls addObject:url];
    message = [[message componentsSeparatedByCharactersInSet:
                            NSCharacterSet.newlineCharacterSet]
        componentsJoinedByString:@" "];
    [self.missingParts
        appendFormat:@"%ld\t%@\t%@\n", (long)status, url, message ?: @""];
}

/* Whether a load of WebKit is for a part of the page that can be seen.  `load` has
 * no public name: it is a _WKResourceLoadInfo. */
- (BOOL)isPart:(NSObject *)load {
    enum {
        Manifest = 0, Beacon = 1, CSPReport = 2, Document = 3, Media = 7, Ping = 9
    };
    @try {
        switch ([[load valueForKey:@"resourceType"] integerValue]) {
        case Manifest:
        case Beacon:
        case CSPReport:
        case Media:
        case Ping:
            return NO;
        case Document:
            /* The page itself has no frame around it. */
            return [load valueForKey:@"parentFrame"] != nil;
        }
    } @catch (NSException *exception) {
        /* Another version of macOS has other names. */
        return NO;
    }
    return YES;
}

/* This one and the next are of _WKResourceLoadDelegate. */
- (void)webView:(WKWebView *)webView
          resourceLoad:(NSObject *)load
    didReceiveResponse:(NSURLResponse *)response {
    if (![response isKindOfClass:NSHTTPURLResponse.class]) return;
    NSInteger status = ((NSHTTPURLResponse *)response).statusCode;
    if (status >= 400 && [self isPart:load]) {
        [self addMissing:response.URL.absoluteString status:status message:nil];
    }
}

- (void)webView:(WKWebView *)webView
            resourceLoad:(NSObject *)load
    didCompleteWithError:(NSError *)error
                response:(NSURLResponse *)response {
    if ([self endsAtProxy:error]) return;
    /* Errors of other domains are for what WebKit does not let the page use, such
     * as a script that is for the pages of another server only. */
    if (![error.domain isEqualToString:NSURLErrorDomain] ||
        error.code == NSURLErrorCancelled || ![self isPart:load]) {
        return;
    }
    NSURL *url = error.userInfo[NSURLErrorFailingURLErrorKey];
    [self addMissing:url.absoluteString
              status:0
             message:error.localizedDescription];
}

/* What missing_parts.js found. */
- (void)userContentController:(WKUserContentController *)controller
      didReceiveScriptMessage:(WKScriptMessage *)message {
    if (![message.body isKindOfClass:NSString.class]) return;
    NSString *text  = message.body;
    NSRange   space = [text rangeOfString:@" "];
    if (space.location == NSNotFound) return;
    NSString *url = [text substringFromIndex:NSMaxRange(space)];
    NSInteger status = text.integerValue;
    BOOL isThere = status > 0 && status < 400;
    if (!isThere && (!self.knowsLoads || [url hasPrefix:@"file:"])) {
        [self addMissing:url status:status message:nil];
    }
}

- (void)webView:(WKWebView *)webView
    didStartProvisionalNavigation:(WKNavigation *)navigation {
    self.nextStatus   = 0;
    self.nextAnswered = nil;
}

/* To know the answer.  The decision is the one of WebKit without this method. */
- (void)webView:(WKWebView *)webView
    decidePolicyForNavigationResponse:(WKNavigationResponse *)navigation
                      decisionHandler:
        (void (^)(WKNavigationResponsePolicy policy))decide {
    NSURLResponse *response = navigation.response;
    if (navigation.forMainFrame &&
        [response isKindOfClass:NSHTTPURLResponse.class]) {
        self.nextStatus   = ((NSHTTPURLResponse *)response).statusCode;
        self.nextAnswered = response.URL;
    }
    BOOL isShown = navigation.canShowMIMEType;
    if (response.URL.fileURL) {
        BOOL isDirectory = NO;
        isShown &= [NSFileManager.defaultManager
                       fileExistsAtPath:response.URL.path
                            isDirectory:&isDirectory] && !isDirectory;
    }
    decide(isShown ? WKNavigationResponsePolicyAllow
                   : WKNavigationResponsePolicyCancel);
}

- (void)webView:(WKWebView *)webView
    didCommitNavigation:(WKNavigation *)navigation {
    self.committed = YES;
    self.status    = self.nextStatus;
    self.answered  = self.nextAnswered;
}

- (void)webView:(WKWebView *)webView
    didFinishNavigation:(WKNavigation *)navigation {
    if (!self.loadDone) self.loadedAt = NSProcessInfo.processInfo.systemUptime;
    self.loadDone = YES;
}

- (void)webView:(WKWebView *)webView
    didFailNavigation:(WKNavigation *)navigation
            withError:(NSError *)error {
    if ([self endsAtProxy:error]) return;
    self.loadError = error;
    self.loadFailed = YES;
    self.loadDone = YES;
}

- (void)webView:(WKWebView *)webView
    didFailProvisionalNavigation:(WKNavigation *)navigation
                       withError:(NSError *)error {
    if ([self endsAtProxy:error]) return;
    self.loadError = error;
    self.loadFailed = YES;
    self.loadDone = YES;
}

- (void)webView:(WKWebView *)webView
    didReceiveAuthenticationChallenge:(NSURLAuthenticationChallenge *)challenge
                    completionHandler:
        (void (^)(NSURLSessionAuthChallengeDisposition disposition,
                  NSURLCredential *credential))answer {
    NSURLProtectionSpace *space = challenge.protectionSpace;
    NSString *method = space.authenticationMethod;
    BOOL wantsPassword =
        [method isEqualToString:NSURLAuthenticationMethodHTTPBasic] ||
        [method isEqualToString:NSURLAuthenticationMethodHTTPDigest] ||
        [method isEqualToString:NSURLAuthenticationMethodNTLM];
    const WkProxy *proxy = &self.requests->proxy;
    if (wantsPassword && space.isProxy && proxy->url) {
        if (proxy->username && challenge.previousFailureCount == 0) {
            answer(NSURLSessionAuthChallengeUseCredential,
                   [NSURLCredential
                       credentialWithUser:@(proxy->username)
                                 password:@(proxy->password)
                              persistence:NSURLCredentialPersistenceForSession]);
            return;
        }
        [self failForProxy];
        answer(NSURLSessionAuthChallengeCancelAuthenticationChallenge, nil);
        return;
    }
    if (!wantsPassword || space.isProxy) {
        answer(NSURLSessionAuthChallengePerformDefaultHandling, nil);
        return;
    }
    BOOL isOurs =
        self.requests->username && is_trusted(self.requests, space.host);
    if (!isOurs && self.committed) {
        /* Go on without one. */
        answer(NSURLSessionAuthChallengePerformDefaultHandling, nil);
    } else if (!isOurs || challenge.previousFailureCount > 0) {
        self.loginError = [NSString
            stringWithFormat:@"%@ %s", space.host,
                             isOurs ? WK_REFUSED_PASSWORD : WK_WANTS_PASSWORD];
        self.status     = 401;
        self.loadFailed = YES;
        self.loadDone = YES;
        answer(NSURLSessionAuthChallengeCancelAuthenticationChallenge, nil);
    } else {
        answer(NSURLSessionAuthChallengeUseCredential,
               [NSURLCredential
                   credentialWithUser:@(self.requests->username)
                             password:@(self.requests->password)
                          persistence:NSURLCredentialPersistenceForSession]);
    }
}

- (void)webViewWebContentProcessDidTerminate:(WKWebView *)webView {
    self.crashed = YES;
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

/* Make WebKit follow the rules of a content blocker.  They are compiled into a
 * file, which is not needed any more once the page has them. */
static int add_content_rules(WKWebViewConfiguration *config,
                             const char *rules) {
    NSURL *directory = [[NSURL fileURLWithPath:NSTemporaryDirectory()]
        URLByAppendingPathComponent:
            [NSString stringWithFormat:@"wkhtmltopdf-%@",
                                       NSUUID.UUID.UUIDString]];
    [NSFileManager.defaultManager createDirectoryAtURL:directory
                           withIntermediateDirectories:YES
                                            attributes:nil
                                                 error:nil];
    __block BOOL done = NO;
    __block WKContentRuleList *list = nil;
    __block NSError *failure = nil;
    [[WKContentRuleListStore storeWithURL:directory]
        compileContentRuleListForIdentifier:@"wkhtmltopdf"
                     encodedContentRuleList:@(rules)
                          completionHandler:^(WKContentRuleList *compiled,
                                              NSError *error) {
        list    = compiled;
        failure = error;
        done    = YES;
    }];
    spin_runloop_until(&done, 60.0);
    [NSFileManager.defaultManager removeItemAtURL:directory error:nil];
    if (!list) {
        snprintf(wk_err_buf, sizeof(wk_err_buf),
                 "could not block local files: %s",
                 failure.localizedDescription.UTF8String ?: "timed out");
        return WK_ERR_RENDER;
    }
    [config.userContentController addContentRuleList:list];
    return WK_OK;
}

/* Follow an option of the user that WebKit has no public setting for.  `key` is the
 * name of the one it has. */
static int set_preference(WKPreferences *preferences, NSString *key, id value,
                          const char *option) {
    @try {
        [preferences setValue:value forKey:key];
        return WK_OK;
    } @catch (NSException *exception) {
        snprintf(wk_err_buf, sizeof(wk_err_buf),
                 "WebKit of this version of macOS cannot do %s", option);
        return WK_ERR_RENDER;
    }
}

static int apply_appearance(WKWebViewConfiguration *config,
                            const WkAppearance *appearance) {
    WKPreferences *preferences = config.preferences;
    int rc = WK_OK;
    if (appearance->minimum_font_size > 0) {
        preferences.minimumFontSize = appearance->minimum_font_size;
    }
    if (!appearance->load_images) {
        rc = set_preference(preferences, @"loadsImagesAutomatically", @NO,
                            "--no-images");
    }
    if (rc == WK_OK && appearance->default_encoding) {
        rc = set_preference(preferences, @"defaultTextEncodingName",
                            @(appearance->default_encoding), "--encoding");
    }
    if (appearance->style_script) {
        /* In a world of its own, where the page cannot see it. */
        [config.userContentController addUserScript:[[WKUserScript alloc]
              initWithSource:@(appearance->style_script)
               injectionTime:WKUserScriptInjectionTimeAtDocumentStart
            forMainFrameOnly:NO
              inContentWorld:[WKContentWorld worldWithName:@"wkhtmltopdf"]]];
    }
    return rc;
}

/* Load pictures and frames with loading=lazy at once: nobody scrolls to them.
 * There is no public name for this, and none at all before macOS 13.3. */
static void load_lazy(WKWebViewConfiguration *config, const WkScripts *scripts) {
    SEL list = NSSelectorFromString(@"_features");
    SEL set  = NSSelectorFromString(@"_setEnabled:forFeature:");
    if (![WKPreferences respondsToSelector:list] ||
        ![config.preferences respondsToSelector:set]) {
        return;
    }
    NSArray *names    = @[ @"LazyImageLoadingEnabled", @"LazyIframeLoadingEnabled" ];
    NSArray *features = ((NSArray *(*)(id, SEL))objc_msgSend)(WKPreferences.class, list);
    for (NSObject *feature in features) {
        @try {
            if (![names containsObject:[feature valueForKey:@"key"]]) continue;
        } @catch (NSException *exception) {
            /* Another version of macOS has other names. */
            return;
        }
        ((void (*)(id, SEL, BOOL, id))objc_msgSend)(config.preferences, set, NO,
                                                    feature);
    }
    [config.userContentController addUserScript:[[WKUserScript alloc]
          initWithSource:@(scripts->loading_property)
           injectionTime:WKUserScriptInjectionTimeAtDocumentStart
        forMainFrameOnly:NO
          inContentWorld:WKContentWorld.pageWorld]];
}

/* Load everything through the proxy. */
static int set_proxy(WKWebsiteDataStore *store, const WkProxy *proxy) {
    if (!proxy->url) return WK_OK;
    if (@available(macOS 14.0, *)) {
        char port[16];
        snprintf(port, sizeof(port), "%d", proxy->port);
        nw_endpoint_t endpoint = nw_endpoint_create_host(proxy->host, port);
        nw_proxy_config_t config =
            proxy->is_socks ? nw_proxy_config_create_socksv5(endpoint)
                            : nw_proxy_config_create_http_connect(endpoint, NULL);
        if (proxy->username) {
            /* Nobody asks for it later with SOCKS.  With HTTP, WebKit asks the delegate
             * only in programs that were built with the SDK of macOS 15 or newer. */
            nw_proxy_config_set_username_and_password(config, proxy->username,
                                                      proxy->password);
        }
        for (const char *const *host = proxy->bypass; *host; host++) {
            nw_proxy_config_add_excluded_domain(config, *host);
        }
        store.proxyConfigurations = @[ config ];
        return WK_OK;
    }
    snprintf(wk_err_buf, sizeof(wk_err_buf),
             "webkit needs macOS 14 or newer for --proxy; chrome does not");
    return WK_ERR_RENDER;
}

static WKWebViewConfiguration *new_configuration(int enable_javascript) {
    WKWebViewConfiguration *config = [[WKWebViewConfiguration alloc] init];
    /* Otherwise cookies and passwords would still be there for the next page. */
    config.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
    /* That is all that separates them.  A pool of its own for each page would have
     * to find the fonts of the user again, which takes longer than to print it. */
    static WKProcessPool *pool;
    if (!pool) pool = [[WKProcessPool alloc] init];
    config.processPool = pool;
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
                 "could not prepare the page: %s",
                 failure.localizedDescription.UTF8String ?: "timed out");
        return WK_ERR_RENDER;
    }
    return WK_OK;
}

/* Evaluate a script that returns a string.  Gives nil if it does not. */
static NSString *evaluate(WKWebView *webView, NSString *script) {
    __block BOOL done = NO;
    __block NSString *answer = nil;
    [webView evaluateJavaScript:script
              completionHandler:^(id result, NSError *error) {
        if ([result isKindOfClass:NSString.class]) answer = result;
        done = YES;
    }];
    spin_runloop_until(&done, 60.0);
    return answer;
}

/* ── Add a style sheet of ours to the page ───────────────────────────────── */

/* It has no quotes and no newlines. */
static int add_style(WKWebView *webView, NSString *css) {
    if (@available(macOS 13.3, *)) {
        /* Not an element, which the page's content security policy could
         * forbid. */
        return run_script(webView, [NSString stringWithFormat:
            @"{ const sheet = new CSSStyleSheet(); sheet.replaceSync('%@');"
             " document.adoptedStyleSheets ="
             " [...document.adoptedStyleSheets, sheet] }", css]);
    }
    return run_script(webView, [NSString stringWithFormat:
        @"{ const style = document.createElement('style');"
         " style.textContent = '%@';"
         " document.documentElement.appendChild(style) }", css]);
}

/* ── What happens in a page once it has loaded ──────────────────────────── */

static void pause_for(NSTimeInterval seconds) {
    BOOL never = NO;
    spin_runloop_until(&never, seconds);
}

static int page_crashed(void) {
    snprintf(wk_err_buf, sizeof(wk_err_buf),
             "the process that renders the page ended");
    return WK_ERR_RENDER;
}

/* Run a script of the user, which sees what those of the page see.  Adds a line
 * to `errors` if it fails. */
static int run_user_script(WKWebView *webView, WKRenderDelegate *delegate,
                           NSString *script, NSMutableString *errors) {
    __block BOOL done = NO;
    __block NSError *failure = nil;
    [webView evaluateJavaScript:script
              completionHandler:^(id result, NSError *error) {
        failure = error;
        done = YES;
    }];
    spin_runloop_until(&done, 60.0);
    if (delegate.crashed) return page_crashed();
    if (!done) {
        snprintf(wk_err_buf, sizeof(wk_err_buf),
                 "a script of --run-script did not end in 60 s");
        return WK_ERR_RENDER;
    }
    /* Most other errors say that there is no Objective-C object for the value of
     * the script, which nobody asked for. */
    if ([failure.domain isEqualToString:WKErrorDomain] &&
        failure.code == WKErrorJavaScriptExceptionOccurred) {
        NSString *message = failure.userInfo[@"WKJavaScriptExceptionMessage"]
                                ?: failure.localizedDescription;
        [errors appendFormat:@"%@\n",
            [message stringByReplacingOccurrencesOfString:@"\n"
                                               withString:@" "]];
    }
    return WK_OK;
}

static int after_load(WKWebView *webView, WKRenderDelegate *delegate,
                      const WkScripts *scripts, NSMutableString *errors) {
    /* Another page may have been printed since this one was loaded. */
    NSTimeInterval readyAt = delegate.loadedAt;
    if (*scripts->run_scripts || scripts->window_status) readyAt = 0;
    for (const char *const *script = scripts->run_scripts; *script; script++) {
        int rc = run_user_script(webView, delegate, @(*script), errors);
        if (rc != WK_OK) return rc;
    }
    if (scripts->window_status) {
        /* For as long as it takes, as in the original. */
        NSString *expected = @(scripts->window_status);
        while (![evaluate(webView, @"window.status") isEqualToString:expected]) {
            if (delegate.crashed) return page_crashed();
            pause_for(0.05);
        }
    }
    /* Pump the run loop so timers / async scripts fire. */
    NSTimeInterval now = NSProcessInfo.processInfo.systemUptime;
    if (readyAt == 0) readyAt = now;
    pause_for(readyAt + scripts->js_delay_ms / 1000.0 - now);
    return delegate.crashed ? page_crashed() : WK_OK;
}

/* ── The window of a page ────────────────────────────────────────────────── */

/* It is never on the screen, and says that it is.  WebKit takes a page for hidden
 * otherwise: no animation gets past its first frame, requestAnimationFrame never
 * calls back, and timers run about five times a second. */
@interface WKPageWindow : NSWindow
@end

@implementation WKPageWindow
- (BOOL)isVisible {
    return YES;
}
- (NSWindowOcclusionState)occlusionState {
    return NSWindowOcclusionStateVisible;
}
@end

/* ── Load a URL into a WKWebView and wait for it to finish ───────────────  */

static int add_cookies(WKWebView *webView, const WkRequests *requests) {
    WKHTTPCookieStore *store =
        webView.configuration.websiteDataStore.httpCookieStore;
    for (const char *const *cookie = requests->cookies; *cookie; cookie += 2) {
        for (const char *const *host = requests->hosts; *host; host++) {
            NSHTTPCookie *new = [NSHTTPCookie cookieWithProperties:@{
                NSHTTPCookieName : @(cookie[0]),
                NSHTTPCookieValue : @(cookie[1]),
                NSHTTPCookieDomain : @(*host),
                NSHTTPCookiePath : @"/",
            }];
            __block BOOL done = NO;
            if (new) {
                [store setCookie:new completionHandler:^{ done = YES; }];
                spin_runloop_until(&done, 60.0);
            }
            if (!done) {
                snprintf(wk_err_buf, sizeof(wk_err_buf),
                         "WebKit did not take the cookie %s", cookie[0]);
                return WK_ERR_RENDER;
            }
        }
    }
    return WK_OK;
}

static int login_failed(WKRenderDelegate *delegate) {
    snprintf(wk_err_buf, sizeof(wk_err_buf), "%s",
             delegate.loginError.UTF8String);
    return WK_ERR_LOAD;
}

/* Say what the server answered.  The page can have gone elsewhere since it was
 * loaded. */
static void give_answer(WKRenderDelegate *delegate, WkAnswer *out_answer) {
    free(out_answer->url);
    const char *url     = delegate.answered.absoluteString.UTF8String;
    out_answer->status  = (int)delegate.status;
    out_answer->url     = url ? strdup(url) : NULL;
}

/* Find out which parts of the page do not load. */
static void follow_parts(WKWebView *webView, WKRenderDelegate *delegate,
                         const WkScripts *scripts) {
    SEL set = NSSelectorFromString(@"_setResourceLoadDelegate:");
    delegate.knowsLoads = [webView respondsToSelector:set];
    if (delegate.knowsLoads) {
        ((void (*)(id, SEL, id))[webView methodForSelector:set])(webView, set,
                                                                 delegate);
    }
    /* In a world of its own, where the page cannot see it. */
    WKContentWorld *world = [WKContentWorld worldWithName:@"wkhtmltopdf"];
    WKUserContentController *content =
        webView.configuration.userContentController;
    [content addScriptMessageHandler:delegate
                        contentWorld:world
                                name:@"wkhtmltopdf"];
    [content addUserScript:[[WKUserScript alloc]
                                 initWithSource:@(scripts->find_missing)
                                  injectionTime:
                                      WKUserScriptInjectionTimeAtDocumentStart
                               forMainFrameOnly:NO
                                 inContentWorld:world]];
}

/* Whether the page has nothing in it, which is not shown as an error is. */
static BOOL is_empty(WKWebView *webView) {
    return [evaluate(webView, @"document.documentElement.outerHTML")
        isEqualToString:@"<html><head></head><body></body></html>"];
}

/* How long a page may take to load, in seconds. */
static const NSTimeInterval kLoadTimeout = 60.0;

static int start_load(WKWebView *webView, WKRenderDelegate *delegate,
                      const char *url, const WkScripts *scripts,
                      const WkRequests *requests) {
    NSURL *nsUrl = url_from_c_string(url);
    if (!nsUrl) {
        snprintf(wk_err_buf, sizeof(wk_err_buf), "it is not a URL");
        return WK_ERR_LOAD;
    }

    delegate.requests = requests;
    follow_parts(webView, delegate, scripts);
    int rc = set_proxy(webView.configuration.websiteDataStore, &requests->proxy);
    if (rc == WK_OK) rc = add_cookies(webView, requests);
    if (rc != WK_OK) return rc;
    NSMutableURLRequest *request = [NSMutableURLRequest requestWithURL:nsUrl];
    for (const char *const *header = requests->headers; *header; header += 2) {
        [request setValue:@(header[1]) forHTTPHeaderField:@(header[0])];
    }
    if (requests->body) {
        request.HTTPMethod = @"POST";
        request.HTTPBody = [NSData dataWithBytes:requests->body
                                          length:requests->body_len];
    }
    [webView loadRequest:request];
    return WK_OK;
}

/* Wait for the page that start_load has asked for, which has as many seconds left,
 * and for its scripts. */
static int finish_load(WKWebView *webView, WKRenderDelegate *delegate,
                       NSTimeInterval seconds, const WkScripts *scripts,
                       const WkAppearance *appearance,
                       char **out_script_errors, WkAnswer *out_answer) {
    spin_runloop_until(&delegate->_loadDone, seconds);
    give_answer(delegate, out_answer);

    if (!delegate.loadDone) {
        out_answer->timed_out = 1;
        snprintf(wk_err_buf, sizeof(wk_err_buf),
                 "it took longer than 60 seconds");
        return WK_ERR_LOAD;
    }
    if (delegate.crashed) return page_crashed();
    if (delegate.loginError) return login_failed(delegate);
    if (delegate.loadFailed) {
        snprintf(wk_err_buf, sizeof(wk_err_buf), "%s",
                 delegate.loadError.localizedDescription.UTF8String
                     ?: "unknown error");
        return WK_ERR_LOAD;
    }
    /* The answer is all there is to say about it. */
    if (delegate.status >= 400 && is_empty(webView)) return WK_ERR_LOAD;

    NSMutableString *errors = [NSMutableString string];
    int rc = after_load(webView, delegate, scripts, errors);
    give_answer(delegate, out_answer);
    if (rc == WK_OK && delegate.loginError) rc = login_failed(delegate);
    if (rc == WK_OK && errors.length > 0) {
        *out_script_errors = strdup(errors.UTF8String);
    }
    if (rc == WK_OK && appearance->style_script) {
        /* The page may have thrown it away. */
        rc = run_script(webView, @(appearance->style_script));
    }
    return rc;
}

/* Width and height of all of the page, which is at least as large as the view.
 * It is laid out first when the view has changed. */
static int content_size(WKWebView *webView, int *width, int *height) {
    __block BOOL done = NO;
    __block NSArray *size = nil;
    [webView evaluateJavaScript:@WK_PAGE_SIZE_SCRIPT
              completionHandler:^(id result, NSError *error) {
        if ([result isKindOfClass:NSArray.class]) size = result;
        done = YES;
    }];
    spin_runloop_until(&done, 60.0);
    if (size.count != 2) {
        snprintf(wk_err_buf, sizeof(wk_err_buf),
                 "WebKit did not say how large the page is");
        return WK_ERR_RENDER;
    }
    *width  = [size[0] intValue];
    *height = [size[1] intValue];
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
 * wk_open_pdf, wk_print_pdf — HTML → PDF via WKWebView's NSPrintOperation
 *
 * Printing splits the document into pages of the paper's size.  The other API,
 * createPDFWithConfiguration, exports the view as one page however tall it is.
 *
 * -[NSPrintOperation runOperation] would block the run loop that WebKit needs
 * to lay out the pages.  runOperationModalForWindow does not.
 * ═══════════════════════════════════════════════════════════════════════════ */

/* What a WkPdfPage is. */
@interface WKPdfPage : NSObject
@end

@implementation WKPdfPage
{
    @public WkPdfOptions _opts;
    @public WKWebView *_webView;
    @public NSWindow *_window;
    @public WKRenderDelegate *_delegate;
    /* When it began to load, as NSProcessInfo.systemUptime says it. */
    @public NSTimeInterval _openedAt;
}
@end

int wk_open_pdf(const char *url, const WkPdfOptions *options,
                const WkPdfPage *beside, WkPdfPage **out_page) {
    @autoreleasepool {
        /* They start fast: see new_configuration. */
        (void)beside;
        wk_err_buf[0] = '\0';
        *out_page = NULL;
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

        WKPdfPage *page = [[WKPdfPage alloc] init];
        page->_opts = *options;
        const WkPdfOptions *opts = &page->_opts;

        /* On screen the page is as wide as it will be on paper. */
        NSRect frame = NSMakeRect(0, 0, opts->view_width, opts->view_height);

        WKWebViewConfiguration *config =
            new_configuration(opts->scripts.enable_javascript);
        int rc = apply_appearance(config, &opts->appearance);
        if (rc == WK_OK && opts->content_rules) {
            rc = add_content_rules(config, opts->content_rules);
        }
        if (rc != WK_OK) return rc;
        load_lazy(config, &opts->scripts);
        if (@available(macOS 13.3, *)) {
            config.preferences.shouldPrintBackgrounds =
                opts->appearance.print_backgrounds != 0;
        }
        WKWebView *webView = [[WKWebView alloc] initWithFrame:frame
                                                configuration:config];
        if (@available(macOS 11.0, *)) {
            webView.mediaType = opts->print_media_type ? @"print" : @"screen";
        }
        /* The paper is white already.  Headers and footers are printed on their
         * own, and would cover the page.  There is no public name for this. */
        [webView setValue:@NO forKey:@"drawsBackground"];

        NSWindow *window = [[WKPageWindow alloc]
            initWithContentRect:frame
                      styleMask:NSWindowStyleMaskBorderless
                        backing:NSBackingStoreBuffered
                          defer:NO];
        [window.contentView addSubview:webView];
        webView.frame = window.contentView.bounds;

        WKRenderDelegate *delegate = [[WKRenderDelegate alloc] init];
        webView.navigationDelegate = delegate;

        page->_webView  = webView;
        page->_window   = window;
        page->_delegate = delegate;
        page->_openedAt = NSProcessInfo.processInfo.systemUptime;
        rc = start_load(webView, delegate, url, &opts->scripts,
                        &opts->requests);
        if (rc != WK_OK) return rc;

        *out_page = (WkPdfPage *)CFBridgingRetain(page);
        return WK_OK;
    }
}

void wk_close_pdf(WkPdfPage *handle) {
    @autoreleasepool {
        WKPdfPage *page = CFBridgingRelease(handle);
        /* The options are gone soon, and nobody waits for the page. */
        page->_webView.navigationDelegate = nil;
        [page->_webView stopLoading];
    }
}

int wk_print_pdf(WkPdfPage *handle,
                 unsigned char **out_data, size_t *out_len,
                 int *out_is_wide, char **out_facts, char **out_unread,
                 char **out_script_errors, WkAnswer *out_answer) {
    @autoreleasepool {
        wk_err_buf[0] = '\0';
        *out_answer = (WkAnswer){ 0, NULL, NULL, 0 };
        *out_is_wide = 0;
        *out_facts = NULL;
        *out_unread = NULL;
        *out_script_errors = NULL;

        WKPdfPage *page = (__bridge WKPdfPage *)handle;
        const WkPdfOptions *opts = &page->_opts;
        WKWebView *webView = page->_webView;
        NSWindow *window = page->_window;
        WKRenderDelegate *delegate = page->_delegate;

        NSTimeInterval isOpenFor = NSProcessInfo.processInfo.systemUptime - page->_openedAt;
        int rc = finish_load(webView, delegate, kLoadTimeout - isOpenFor,
                             &opts->scripts, &opts->appearance,
                             out_script_errors, out_answer);
        if (rc != WK_OK) return rc;

        NSString *facts = evaluate(webView, @(opts->page_facts));

        /* ── Paper ───────────────────────────────────────────────────── */
        const WkPaper *paper = &opts->paper;
        if (opts->wide_from > 0) {
            int page_width, page_height;
            rc = content_size(webView, &page_width, &page_height);
            if (rc != WK_OK) return rc;
            if (page_width > opts->wide_from) {
                paper = &opts->wide_paper;
                *out_is_wide = 1;
            }
        }
        const double mm2pt = 72.0 / 25.4;
        NSPrintInfo *info =
            [[NSPrintInfo alloc] initWithDictionary:@{}];
        info.paperSize = NSMakeSize(paper->width_mm * mm2pt,
                                    paper->height_mm * mm2pt);
        info.topMargin    = paper->margin_top_mm    * mm2pt;
        info.bottomMargin = paper->margin_bottom_mm * mm2pt;
        info.leftMargin   = paper->margin_left_mm   * mm2pt;
        info.rightMargin  = paper->margin_right_mm  * mm2pt;
        info.horizontallyCentered = NO;
        info.verticallyCentered   = NO;

        if (info.paperSize.width <= info.leftMargin + info.rightMargin ||
            info.paperSize.height <= info.topMargin + info.bottomMargin) {
            snprintf(wk_err_buf, sizeof(wk_err_buf),
                     "the margins leave no room on the page");
            return WK_ERR_RENDER;
        }

        /* What the page's own rules may not change. */
        NSString *css = [NSString stringWithUTF8String:paper->css];
        if (@available(macOS 13.3, *)) {
            /* See shouldPrintBackgrounds above. */
        } else if (opts->appearance.print_backgrounds) {
            css = [css stringByAppendingString:
                @" :root { -webkit-print-color-adjust: exact }"];
        }
        rc = add_style(webView, css);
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
        *out_facts = facts ? strdup(facts.UTF8String) : NULL;
        out_answer->missing_parts = strdup(delegate.missingParts.UTF8String);

        return WK_OK;
    }
}

/* ═══════════════════════════════════════════════════════════════════════════
 * wk_render_png — HTML → PNG via WKWebView + takeSnapshot
 * ═══════════════════════════════════════════════════════════════════════════ */

/* Pictures have one pixel for each CSS pixel, whatever the screen has. */
@interface WKPictureWindow : WKPageWindow
@end

@implementation WKPictureWindow
- (CGFloat)backingScaleFactor {
    return 1.0;
}
@end

/* A long page is drawn in parts of this height: WebKit has limits for one. */
static const int kStripHeight = 4096;

/* Take a picture of a part of the view, and draw it into `target`. */
static int draw_snapshot(WKWebView *webView, NSRect part,
                         CGContextRef context, CGRect target) {
    __block NSImage *snapshot = nil;
    __block NSError *failure  = nil;
    __block BOOL     done     = NO;

    WKSnapshotConfiguration *config = [[WKSnapshotConfiguration alloc] init];
    config.rect = part;
    [webView takeSnapshotWithConfiguration:config
                         completionHandler:^(NSImage *image, NSError *error) {
        snapshot = image;
        failure  = error;
        done     = YES;
    }];
    spin_runloop_until(&done, 60.0);

    CGImageRef image = [snapshot CGImageForProposedRect:NULL
                                                context:nil
                                                  hints:nil];
    if (!image) {
        snprintf(wk_err_buf, sizeof(wk_err_buf), "snapshot failed: %s",
                 failure.localizedDescription.UTF8String ?: "timed out");
        return WK_ERR_RENDER;
    }
    CGContextDrawImage(context, target, image);
    return WK_OK;
}

/* Draw a part of the page into `target`, whatever the view shows of it.
 *
 * Snapshots are blank outside of the view, and this export is not.  It is made
 * of shapes and not of pixels, so effects can look different: that is why it is
 * not used for every page. */
static int draw_export(WKWebView *webView, NSRect part,
                       CGContextRef context, CGRect target) {
    __block NSData  *data    = nil;
    __block NSError *failure = nil;
    __block BOOL     done    = NO;

    if (@available(macOS 11.0, *)) {
        WKPDFConfiguration *config = [[WKPDFConfiguration alloc] init];
        config.rect = part;
        [webView createPDFWithConfiguration:config
                          completionHandler:^(NSData *pdf, NSError *error) {
            data    = pdf;
            failure = error;
            done    = YES;
        }];
        spin_runloop_until(&done, 60.0);
    }

    CGPDFDocumentRef document = NULL;
    if (data) {
        CGDataProviderRef provider =
            CGDataProviderCreateWithCFData((__bridge CFDataRef)data);
        document = CGPDFDocumentCreateWithProvider(provider);
        CGDataProviderRelease(provider);
    }
    if (!document) {
        snprintf(wk_err_buf, sizeof(wk_err_buf),
                 "could not draw the page: %s",
                 failure.localizedDescription.UTF8String ?: "timed out");
        return WK_ERR_RENDER;
    }
    CGContextSaveGState(context);
    CGContextClipToRect(context, target);
    CGContextTranslateCTM(context, target.origin.x, target.origin.y);
    CGContextDrawPDFPage(context, CGPDFDocumentGetPage(document, 1));
    CGContextRestoreGState(context);
    CGPDFDocumentRelease(document);
    return WK_OK;
}

int wk_render_png(const char *url,
                  int viewport_width, int viewport_height,
                  int smart_width,
                  const WkScripts *scripts,
                  const char *content_rules,
                  const WkRequests *requests,
                  const WkAppearance *appearance,
                  unsigned char **out_data, size_t *out_len,
                  char **out_script_errors, WkAnswer *out_answer) {
    @autoreleasepool {
        wk_err_buf[0] = '\0';
        *out_answer = (WkAnswer){ 0, NULL, NULL, 0 };
        *out_script_errors = NULL;
        if (!on_main_thread()) return WK_ERR_INIT;

        if (NSApp == nil) {
            [NSApplication sharedApplication];
            [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        }

        /* Low at first, as the original does it: a page is not lower than its
         * view. */
        int width  = viewport_width;
        int height = viewport_height > 0 ? viewport_height : 10;
        NSRect frame = NSMakeRect(0, 0, width, height);

        WKWebViewConfiguration *config =
            new_configuration(scripts->enable_javascript);
        int rc = apply_appearance(config, appearance);
        if (rc == WK_OK && content_rules) {
            rc = add_content_rules(config, content_rules);
        }
        if (rc != WK_OK) return rc;
        load_lazy(config, scripts);
        WKWebView *webView = [[WKWebView alloc] initWithFrame:frame
                                                configuration:config];

        NSWindow *window = [[WKPictureWindow alloc]
            initWithContentRect:frame
                      styleMask:NSWindowStyleMaskBorderless
                        backing:NSBackingStoreBuffered
                          defer:NO];
        [window.contentView addSubview:webView];

        WKRenderDelegate *delegate = [[WKRenderDelegate alloc] init];
        webView.navigationDelegate = delegate;

        rc = start_load(webView, delegate, url, scripts, requests);
        if (rc != WK_OK) return rc;
        rc = finish_load(webView, delegate, kLoadTimeout, scripts, appearance,
                         out_script_errors, out_answer);
        if (rc != WK_OK) return rc;

        /* They would take room from the page. */
        rc = add_style(webView, @WK_HIDE_SCROLL_BARS);
        if (rc != WK_OK) return rc;

        int page_width, page_height;
        rc = content_size(webView, &page_width, &page_height);
        if (rc != WK_OK) return rc;
        if (smart_width && page_width > width) {
            width = page_width;
            [webView setFrameSize:NSMakeSize(width, height)];
            rc = content_size(webView, &page_width, &page_height);
            if (rc != WK_OK) return rc;
        }
        /* As high as the page, unless that makes the page higher: something in
         * it is as high as the view then, and would push the rest out. */
        BOOL fits_view = YES;
        if (viewport_height <= 0) {
            height = page_height;
            [webView setFrameSize:NSMakeSize(width, height)];
            rc = content_size(webView, &page_width, &page_height);
            if (rc != WK_OK) return rc;
            fits_view = page_height <= height;
        }
        if (!fits_view) {
            [webView setFrameSize:NSMakeSize(width, WK_SCREEN_HEIGHT)];
            rc = content_size(webView, &page_width, &height);
            if (rc != WK_OK) return rc;
        }

        CGColorSpaceRef colours = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
        CGContextRef context = CGBitmapContextCreate(
            NULL, width, height, 8, 0, colours,
            (CGBitmapInfo)kCGImageAlphaNoneSkipLast);
        CGColorSpaceRelease(colours);
        if (!context) {
            snprintf(wk_err_buf, sizeof(wk_err_buf),
                     "no room for a picture of %d x %d pixels", width, height);
            return WK_ERR_RENDER;
        }
        CGContextSetGrayFillColor(context, 1, 1);
        CGContextFillRect(context, CGRectMake(0, 0, width, height));
        for (int top = 0; rc == WK_OK && top < height; top += kStripHeight) {
            int strip = MIN(kStripHeight, height - top);
            NSRect part = NSMakeRect(0, top, width, strip);
            /* The page counts from the top, the picture from the bottom. */
            CGRect target = CGRectMake(0, height - top - strip, width, strip);
            rc = fits_view ? draw_snapshot(webView, part, context, target)
                           : draw_export(webView, part, context, target);
        }
        CGImageRef picture =
            rc == WK_OK ? CGBitmapContextCreateImage(context) : NULL;
        CGContextRelease(context);
        if (rc != WK_OK) return rc;

        NSData *pngData = nil;
        if (picture) {
            NSBitmapImageRep *rep =
                [[NSBitmapImageRep alloc] initWithCGImage:picture];
            pngData = [rep representationUsingType:NSBitmapImageFileTypePNG
                                        properties:@{}];
            CGImageRelease(picture);
        }
        if (pngData.length == 0) {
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
        out_answer->missing_parts = strdup(delegate.missingParts.UTF8String);

        return WK_OK;
    }
}
