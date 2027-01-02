/*
 * webkit_render.h — Cross-platform headless WebKit rendering helpers.
 *
 * macOS:  Implemented via WKWebView (WebKit.framework + AppKit.framework).
 * Linux:  Implemented via WebKitGTK (libwebkit2gtk + GTK 3).
 *
 * These functions are called from Rust through FFI defined in
 * crates/core/src/webkit.rs.  They are synchronous: each call blocks the
 * calling thread until the render completes or times out.  Only what
 * wk_open_pdf() starts goes on while others are called.
 */

#ifndef WEBKIT_RENDER_H
#define WEBKIT_RENDER_H

#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ── Return codes ────────────────────────────────────────────────────────── */

#define WK_OK            0
#define WK_ERR_INIT     -1   /* toolkit / display initialisation failed    */
#define WK_ERR_LOAD     -2   /* page load failed or timed out              */
#define WK_ERR_RENDER   -3   /* PDF / screenshot creation failed           */
#define WK_ERR_IO       -4   /* I/O error (temp file, memory allocation)   */

/* The view of a page that is higher the higher its view is, in CSS pixels.
 * The same as SCREEN_HEIGHT in renderer.rs. */
#define WK_SCREEN_HEIGHT 768

/* Gives the width and height of all of the page.  A page that cannot be
 * scrolled sideways is as wide as its view, whatever sticks out of it.
 * The same as PAGE_SIZE_SCRIPT in renderer.rs. */
#define WK_PAGE_SIZE_SCRIPT                                                 \
    "(() => {"                                                              \
    "  const root = document.documentElement;"                              \
    "  const page = document.scrollingElement || root;"                     \
    "  const styles = [root, document.body].filter(Boolean)"                \
    "    .map(element => getComputedStyle(element).overflowX);"             \
    "  const overflow = styles.find(value => value !== 'visible');"         \
    "  const isFixed = overflow === 'hidden' || overflow === 'clip';"       \
    "  return [isFixed ? page.clientWidth : page.scrollWidth,"              \
    "          page.scrollHeight];"                                         \
    "})()"

/* Style sheet that hides the scroll bars of the page, but not those in it. */
#define WK_HIDE_SCROLL_BARS                                                 \
    ":root::-webkit-scrollbar, body::-webkit-scrollbar"                     \
    " { display: none !important }"

/* ── Scripts ─────────────────────────────────────────────────────────────── */

typedef struct {
    /* 0 keeps the page from running scripts. */
    int    enable_javascript;
    /* What happens once the page has loaded, in this order: these scripts run in
     * it, then window.status becomes this string, and then some time passes.
     * The list ends with NULL, and the string may be NULL.  Both have to be empty
     * if the page may not run scripts. */
    const char *const *run_scripts;
    const char *window_status;
    int    js_delay_ms;
    /* On macOS, a script that sends what it finds of the parts of a page that do
     * not load to the message handler `wkhtmltopdf`: see missing_parts.js.  NULL
     * elsewhere. */
    const char        *find_missing;
    /* What a page needs when WebKit is not lazy: see loading_property.js. */
    const char        *loading_property;
} WkScripts;

/* ── Proxy ───────────────────────────────────────────────────────────────── */

/* What a page and what it loads come through: see proxy.rs. */
typedef struct {
    /* NULL if there is none.  Otherwise the URL, without the username and the
     * password, and the same in parts.  Here an address of IPv6 has no
     * brackets. */
    const char *url;
    const char *host;
    int         port;
    int         is_socks;
    /* NULL if there is no password. */
    const char *username;
    const char *password;
    /* The hosts to ask without it.  The list ends with NULL. */
    const char *const *bypass;
    /* What to tell the user when it wants a password, and when it refuses the one
     * it got. */
    const char *wants_password;
    const char *refused_password;
} WkProxy;

/* ── Requests ────────────────────────────────────────────────────────────── */

/* What goes along with the requests of a page: see requests.rs.  All lists end
 * with NULL. */
typedef struct {
    /* Who may get the cookies and the password.  One that starts with a dot
     * stands for the host after it and for all below that. */
    const char *const *hosts;
    /* A name, its value, the next name, and so on. */
    const char *const *cookies;
    /* The same, for the request for the page itself. */
    const char *const *headers;
    /* NULL if there is no password. */
    const char *username;
    const char *password;
    /* What to post to the page, or NULL to get it.  Where the engine cannot be
     * given that, it is NULL and there is a script that posts the same when it
     * runs in a page. */
    const unsigned char *body;
    size_t body_len;
    const char *form_script;
    WkProxy proxy;
} WkRequests;

/* What a server did, after its name.  The same as in requests.rs. */
#define WK_REFUSED_PASSWORD "refused the username or the password"
#define WK_WANTS_PASSWORD   "wants a username and a password"

/* ── Appearance ──────────────────────────────────────────────────────────── */

/* How the page looks, besides what it says itself: see appearance.rs. */
typedef struct {
    /* For PDF.  Pictures always have them. */
    int    print_backgrounds;
    int    load_images;
    /* In CSS pixels.  0 leaves the engine's default. */
    int    minimum_font_size;
    /* The encoding of pages that do not say theirs, or NULL. */
    const char *default_encoding;
    /* A style sheet to add to the page, and a script that does that, or both NULL.
     * The script is for every page whose scripts can run: the PDF is searched for
     * marks that the page is given, and a style sheet of the user in the engine
     * could hide them. */
    const char *style_sheet;
    const char *style_script;
} WkAppearance;

/* ── PDF rendering options ───────────────────────────────────────────────── */

/* The margins are inside the paper. */
typedef struct {
    double width_mm;
    double height_mm;
    double margin_top_mm;
    double margin_bottom_mm;
    double margin_left_mm;
    double margin_right_mm;
    /* Style sheet to add to the page.  It has no quotes and no newlines. */
    const char *css;
} WkPaper;

typedef struct {
    WkPaper paper;
    /* The paper for pages that are wider than wide_from CSS pixels.  0 is no
     * limit. */
    WkPaper wide_paper;
    int    wide_from;
    /* The view to load the page in, in CSS pixels. */
    int    view_width;
    int    view_height;
    WkAppearance appearance;
    WkScripts scripts;
    /* Use the page's print styles instead of its screen styles. */
    int    print_media_type;
    /* The script screen_styles.js, for engines that have no setting for the
     * screen styles. */
    const char *screen_styles;
    /* What the page may not load, as the rules of a content blocker in JSON, or
     * NULL. */
    const char *content_rules;
    /* A script that returns a string, to evaluate before the page prints. */
    const char *page_facts;
    WkRequests requests;
} WkPdfOptions;

/* ── Answer ──────────────────────────────────────────────────────────────── */

/* What a server answered for the page. */
typedef struct {
    /* Of HTTP, such as 404, or 0 if there is none. */
    int    status;
    /* The URL that it is for, as a malloc'd string to free with wk_free(), or
     * NULL. */
    char  *url;
    /* The parts of the page that may not have loaded, such as pictures, once it is
     * rendered: a line for each, with what the server answered as above, the URL and
     * what else there is to say about it, and tabs between them.  Freed like url. */
    char  *missing_parts;
    /* On macOS, whether the page did not load in time.  0 elsewhere. */
    int    timed_out;
} WkAnswer;

/* ── Functions ───────────────────────────────────────────────────────────── */

/* A page that loads, or has loaded, in order to be printed. */
typedef struct WkPdfPage WkPdfPage;

/**
 * Start to load an HTML page.  Several can be open at the same time: each loads
 * and runs its scripts while another one is waited for or printed.
 *
 * @param url        URL string: http://, https://, file://, or a bare
 *                   local path (which is converted to file:// internally).
 * @param opts       PDF rendering options (page size, margins, etc.).  They are
 *                   copied, but what they point to has to stay until the page
 *                   is closed.
 * @param beside     An open page with the same options, or NULL.  Where engines
 *                   start processes for each page that take long to start, the
 *                   two share them, and what servers store, such as cookies.
 * @param out_page   On success, receives the page.  The caller must close it
 *                   with wk_close_pdf().
 * @return           WK_OK on success; a negative WK_ERR_* code on failure.
 *                   Call wk_last_error() for a human-readable message.
 */
int wk_open_pdf(const char *url, const WkPdfOptions *opts,
                const WkPdfPage *beside, WkPdfPage **out_page);

/**
 * Wait for a page, and for its scripts as WkScripts says, and render it to PDF.
 * Once for each page.
 *
 * @param page       The page.
 * @param out_data   On success, receives a malloc'd buffer with the PDF
 *                   bytes.  The caller must free it with wk_free().
 * @param out_len    On success, receives the length of *out_data.
 * @param out_is_wide On success, says whether it is on opts->wide_paper.
 * @param out_facts  On success, receives what opts->page_facts returned, as a
 *                   malloc'd string to free with wk_free(), or NULL if it
 *                   returned none.
 * @param out_unread On success, receives NULL or a malloc'd string to free
 *                   with wk_free(): a line for each URL that may still apply
 *                   its print styles although they were not asked for.
 * @param out_script_errors Receives NULL or a malloc'd string to free with
 *                   wk_free(), whatever is returned: a line for each of the
 *                   run_scripts that failed.
 * @param out_answer Receives what the server answered, whatever is returned.  A
 *                   page that says that there was an error is printed like any
 *                   other, but one with nothing in it is a WK_ERR_LOAD.
 * @return           The same as for wk_open_pdf().
 */
int wk_print_pdf(WkPdfPage *page,
                 unsigned char **out_data,
                 size_t *out_len,
                 int *out_is_wide,
                 char **out_facts,
                 char **out_unread,
                 char **out_script_errors,
                 WkAnswer *out_answer);

/** Close a page, whether or not it was printed. */
void wk_close_pdf(WkPdfPage *page);

/**
 * Take a PNG picture of an HTML page via WebKit.
 *
 * @param url              URL string (same formats as wk_open_pdf).
 * @param viewport_width   Width of the picture in CSS pixels, above 0.
 * @param viewport_height  Height of the picture in CSS pixels; 0 takes the
 *                         whole page.
 * @param smart_width      Widen the picture when the page does not fit.
 * @param scripts          The scripts that run in the page.
 * @param content_rules    The same as in WkPdfOptions.
 * @param requests         What goes along with the requests of the page.
 * @param appearance       How the page looks.
 * @param out_data         On success, receives malloc'd PNG bytes.
 * @param out_len          On success, receives the length of *out_data.
 * @param out_script_errors  The same as for wk_print_pdf.
 * @param out_answer       The same as for wk_print_pdf.
 * @return                 WK_OK on success; negative WK_ERR_* on failure.
 */
int wk_render_png(const char *url,
                  int viewport_width,
                  int viewport_height,
                  int smart_width,
                  const WkScripts *scripts,
                  const char *content_rules,
                  const WkRequests *requests,
                  const WkAppearance *appearance,
                  unsigned char **out_data,
                  size_t *out_len,
                  char **out_script_errors,
                  WkAnswer *out_answer);

/**
 * Return a human-readable error message from the last failed call.
 * The returned pointer is thread-local and valid until the next call
 * from the same thread.
 */
const char *wk_last_error(void);

/** Free memory allocated by wk_print_pdf / wk_render_png. */
void wk_free(void *ptr);

#ifdef __cplusplus
}
#endif

#endif /* WEBKIT_RENDER_H */
