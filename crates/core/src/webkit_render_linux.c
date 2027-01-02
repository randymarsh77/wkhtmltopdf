/*
 * webkit_render_linux.c — WebKit rendering helpers for Linux.
 *
 * Uses WebKitGTK (webkit2gtk) for both PDF and PNG output.
 * Compiled by the cc crate when the target is Linux and
 * pkg-config finds webkit2gtk-4.1 (or webkit2gtk-4.0).
 *
 * PDF:  WebKitPrintOperation with "Print to File" settings.
 * PNG:  webkit_web_view_get_snapshot → cairo → PNG bytes.
 */

#include <gtk/gtk.h>
#include <webkit2/webkit2.h>
#include <cairo.h>
#include <stdlib.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>
#include <limits.h>
#include "webkit_render.h"

/* ── Thread-local error buffer ───────────────────────────────────────────── */

static _Thread_local char wk_err_buf[2048] = {0};

const char *wk_last_error(void) {
    return wk_err_buf;
}

void wk_free(void *ptr) {
    free(ptr);
}

/* ── GTK initialization ──────────────────────────────────────────────────── */

static gboolean gtk_inited = FALSE;

static int ensure_gtk(void) {
    if (gtk_inited) return 0;
    /* Xvfb starts anew when its last client has left, and refuses whoever
     * comes at that moment: another conversion, where many share a display.
     * Without a display at all there is nothing to wait for. */
    gboolean has_display = g_getenv("DISPLAY") || g_getenv("WAYLAND_DISPLAY");
    for (int attempt = 0; attempt < 10 && !gtk_inited; attempt++) {
        if (attempt > 0) {
            if (!has_display) break;
            g_usleep(100 * 1000);
        }
        gtk_inited = gtk_init_check(NULL, NULL);
    }
    if (!gtk_inited) {
        snprintf(wk_err_buf, sizeof(wk_err_buf),
                 "GTK init failed – no display available? "
                 "Try: GDK_BACKEND=x11 xvfb-run <command>");
        return WK_ERR_INIT;
    }
    return WK_OK;
}

/* ── Load context (shared between load callbacks and main loop) ──────── */

typedef struct {
    GMainLoop  *loop;
    /* The page may not load every local file. */
    gboolean    blocks_files;
    /* There is something of the page. */
    gboolean    committed;
    /* The page has gone elsewhere before it was loaded. */
    gboolean    replaced;
    gboolean    done;
    gboolean    failed;
    /* When it was done, as g_get_monotonic_time() says it. */
    gint64      done_at;
    /* Ends it when it takes too long.  0 once that has happened. */
    guint       timer;
    char        msg[1024];
} LoadCtx;

/* Who wants to know that a server wants another password. */
typedef struct {
    const WkRequests *requests;
    LoadCtx          *load;
    gboolean          failed;
    /* 401, or 407 if it is the proxy. */
    int               status;
    char              msg[1024];
} LoginCtx;

/* What happens after this is not what the user asked for. */
static void end_load(LoadCtx *ctx) {
    ctx->done    = TRUE;
    ctx->done_at = g_get_monotonic_time();
    g_main_loop_quit(ctx->loop);
}

static void on_load_changed(WebKitWebView *wv, WebKitLoadEvent event,
                             gpointer data) {
    LoadCtx *ctx = data;
    if (ctx->done) return;
    if (event == WEBKIT_LOAD_COMMITTED) {
        ctx->committed = TRUE;
    } else if (event == WEBKIT_LOAD_FINISHED) {
        if (ctx->replaced) {
            /* This was the page before.  The other one has its own. */
            ctx->replaced = FALSE;
            return;
        }
        end_load(ctx);
    }
}

static gboolean on_load_failed(WebKitWebView *wv, WebKitLoadEvent event,
                                const gchar *uri, GError *err,
                                gpointer data) {
    LoadCtx *ctx = data;
    /* Where the page goes later may fail.  WebKit would show a page about that. */
    if (ctx->done) return TRUE;   /* handled */
    if (g_error_matches(err, WEBKIT_NETWORK_ERROR,
                        WEBKIT_NETWORK_ERROR_CANCELLED)) {
        ctx->replaced = TRUE;
        return TRUE;
    }
    /* A page that is not let go to a file is shown as far as it got. */
    if (!ctx->blocks_files || !ctx->committed ||
        !g_str_has_prefix(uri, "file:")) {
        snprintf(ctx->msg, sizeof(ctx->msg), "%s", err->message);
        ctx->failed = TRUE;
    }
    end_load(ctx);
    return TRUE;   /* handled */
}

/* Whether a host may get the cookies and the password. */
static gboolean is_trusted(const WkRequests *requests, const char *name) {
    /* Here an address may have no brackets, which it has in a URL. */
    gboolean is_bare = strchr(name, ':') && name[0] != '[';
    char *host = g_ascii_strdown(name, -1);
    char *full = g_strdup_printf(is_bare ? "[%s]" : "%s", host);
    char *below = g_strdup_printf(".%s", full);
    gboolean trusted = FALSE;
    for (const char *const *own = requests->hosts; *own; own++) {
        trusted |= (*own)[0] == '.' ? g_str_has_suffix(below, *own)
                                    : !strcmp(full, *own);
    }
    g_free(below);
    g_free(full);
    g_free(host);
    return trusted;
}

/* There is nothing to show. */
static void fail_login(LoginCtx *ctx, WebKitAuthenticationRequest *request,
                       int status, const char *message) {
    ctx->failed = TRUE;
    ctx->status = status;
    snprintf(ctx->msg, sizeof(ctx->msg), "%s", message);
    if (!ctx->load->done) {
        snprintf(ctx->load->msg, sizeof(ctx->load->msg), "%s", ctx->msg);
        ctx->load->failed = TRUE;
        end_load(ctx->load);
    }
    webkit_authentication_request_cancel(request);
}

/* `what` the host of a request did. */
static void fail_server_login(LoginCtx *ctx,
                              WebKitAuthenticationRequest *request,
                              const char *what) {
    char *message = g_strdup_printf(
        "%s %s", webkit_authentication_request_get_host(request), what);
    fail_login(ctx, request, 401, message);
    g_free(message);
}

static void log_in(WebKitAuthenticationRequest *request, const char *username,
                   const char *password) {
    WebKitCredential *credential = webkit_credential_new(
        username, password, WEBKIT_CREDENTIAL_PERSISTENCE_FOR_SESSION);
    webkit_authentication_request_authenticate(request, credential);
    webkit_credential_free(credential);
}

static gboolean on_authenticate(WebKitWebView *wv,
                                WebKitAuthenticationRequest *request,
                                gpointer data) {
    LoginCtx         *ctx      = data;
    const WkRequests *requests = ctx->requests;
    const char *host = webkit_authentication_request_get_host(request);
    gboolean is_retry = webkit_authentication_request_is_retry(request);
    if (webkit_authentication_request_is_for_proxy(request)) {
        const WkProxy *proxy = &requests->proxy;
        if (!proxy->url) {
            webkit_authentication_request_authenticate(request, NULL);
        } else if (!proxy->username || is_retry) {
            /* Nothing would load. */
            fail_login(ctx, request, 407,
                       is_retry ? proxy->refused_password
                                : proxy->wants_password);
        } else {
            log_in(request, proxy->username, proxy->password);
        }
        return TRUE;   /* handled */
    }
    gboolean is_ours = requests->username && is_trusted(requests, host);
    if (!is_ours && !ctx->load->done && !ctx->load->committed) {
        /* That is for the page itself. */
        fail_server_login(ctx, request, WK_WANTS_PASSWORD);
    } else if (!is_ours) {
        /* Go on without one.  Otherwise a dialog would wait for somebody. */
        webkit_authentication_request_authenticate(request, NULL);
    } else if (is_retry) {
        fail_server_login(ctx, request, WK_REFUSED_PASSWORD);
    } else {
        log_in(request, requests->username, requests->password);
    }
    return TRUE;   /* handled */
}

/* Nobody waits for what the page asks for later. */
static gboolean on_later_authenticate(WebKitWebView *wv,
                                      WebKitAuthenticationRequest *request,
                                      gpointer data) {
    webkit_authentication_request_authenticate(request, NULL);
    return TRUE;   /* handled */
}

static gboolean load_timeout(gpointer data) {
    LoadCtx *ctx = data;
    ctx->timer = 0;
    if (!ctx->done) {
        snprintf(ctx->msg, sizeof(ctx->msg), "it took longer than 60 seconds");
        ctx->failed = TRUE;
        end_load(ctx);
    }
    return G_SOURCE_REMOVE;
}

/* Nobody is there to answer a dialog, so accept what the page suggests. */
static gboolean on_script_dialog(WebKitWebView *wv, WebKitScriptDialog *dialog,
                                 gpointer data) {
    switch (webkit_script_dialog_get_dialog_type(dialog)) {
    case WEBKIT_SCRIPT_DIALOG_CONFIRM:
    case WEBKIT_SCRIPT_DIALOG_BEFORE_UNLOAD_CONFIRM:
        webkit_script_dialog_confirm_set_confirmed(dialog, TRUE);
        break;
    case WEBKIT_SCRIPT_DIALOG_PROMPT:
        webkit_script_dialog_prompt_set_text(
            dialog, webkit_script_dialog_prompt_get_default_text(dialog));
        break;
    default:
        break;
    }
    return TRUE;   /* handled: do not show it */
}

/* ── JS-delay helper ─────────────────────────────────────────────────────── */

static gboolean js_delay_done(gpointer data) {
    g_main_loop_quit((GMainLoop *)data);
    return G_SOURCE_REMOVE;
}

/* ── Common: create web view, load URL, wait ─────────────────────────────── */

/* Remember what the page loads, by the URL it asked for. */
static void on_resource_load_started(WebKitWebView *wv,
                                     WebKitWebResource *resource,
                                     WebKitURIRequest *request, gpointer data) {
    g_hash_table_insert(data, g_strdup(webkit_uri_request_get_uri(request)),
                        g_object_ref(resource));
}

/* ── Parts of the page that do not load ──────────────────────────────────── */

/* The view has WkAnswer.missing_parts under this name, as a GString. */
static const char kMissingParts[] = "wkhtmltopdf-missing-parts";

static void add_missing(WebKitWebView *wv, WebKitWebResource *resource,
                        int status, const char *message) {
    /* The page itself is not a part of it. */
    if (g_object_get_data(G_OBJECT(resource), "is-page")) return;
    char *line = g_strdup(message);
    g_strdelimit(line, "\r\n", ' ');
    g_string_append_printf(g_object_get_data(G_OBJECT(wv), kMissingParts),
                           "%d\t%s\t%s\n", status,
                           webkit_web_resource_get_uri(resource), line);
    g_free(line);
}

static int status_of(WebKitWebResource *resource) {
    WebKitURIResponse *response = webkit_web_resource_get_response(resource);
    return response ? (int)webkit_uri_response_get_status_code(response) : 0;
}

static void on_part_finished(WebKitWebResource *resource, gpointer wv) {
    int status = status_of(resource);
    if (status >= 400) add_missing(wv, resource, status, "");
}

/* It finishes too, after this. */
static void on_part_failed(WebKitWebResource *resource, GError *err,
                           gpointer wv) {
    /* Errors without a domain are for what WebKit does not let the page use, such
     * as a script that is for the pages of another server only. */
    if (status_of(resource) >= 400 || !*g_quark_to_string(err->domain) ||
        g_error_matches(err, WEBKIT_NETWORK_ERROR,
                        WEBKIT_NETWORK_ERROR_CANCELLED)) {
        return;
    }
    add_missing(wv, resource, 0, err->message);
}

static void on_part_started(WebKitWebView *wv, WebKitWebResource *resource,
                            WebKitURIRequest *request, gpointer data) {
    if (resource == webkit_web_view_get_main_resource(wv)) {
        g_object_set_data(G_OBJECT(resource), "is-page", GINT_TO_POINTER(1));
    }
    /* The view can be gone before the resource is. */
    g_signal_connect_object(resource, "finished", G_CALLBACK(on_part_finished),
                            wv, 0);
    g_signal_connect_object(resource, "failed", G_CALLBACK(on_part_failed), wv,
                            0);
}

static void free_string(gpointer string) {
    g_string_free(string, TRUE);
}

static void follow_parts(WebKitWebView *wv) {
    g_object_set_data_full(G_OBJECT(wv), kMissingParts, g_string_new(NULL),
                           free_string);
    g_signal_connect(wv, "resource-load-started", G_CALLBACK(on_part_started),
                     NULL);
}

static char *copy_missing_parts(WebKitWebView *wv) {
    GString *parts = g_object_get_data(G_OBJECT(wv), kMissingParts);
    return strdup(parts->str);
}

/* Where scripts of ours run, so that the page cannot see them. */
static const char *const kWorld = "wkhtmltopdf";

static void add_style(WebKitUserContentManager *content, const char *css) {
    /* In our world, which then lasts as long as the view.  Since WebKitGTK 2.52
     * one that nothing belongs to is gone after a script, with all that the
     * script has left in it. */
    WebKitUserStyleSheet *sheet = webkit_user_style_sheet_new_for_world(
        css, WEBKIT_USER_CONTENT_INJECT_TOP_FRAME,
        WEBKIT_USER_STYLE_LEVEL_USER, kWorld, NULL, NULL);
    webkit_user_content_manager_add_style_sheet(content, sheet);
    webkit_user_style_sheet_unref(sheet);
}

/* Load the page the way the user wants it to look. */
static void apply_appearance(WebKitSettings *settings,
                             WebKitUserContentManager *content,
                             const WkAppearance *appearance) {
    webkit_settings_set_print_backgrounds(settings,
                                          appearance->print_backgrounds != 0);
    webkit_settings_set_auto_load_images(settings,
                                         appearance->load_images != 0);
    if (appearance->minimum_font_size > 0) {
        webkit_settings_set_minimum_font_size(
            settings, (guint32)appearance->minimum_font_size);
    }
    if (appearance->default_encoding) {
        webkit_settings_set_default_charset(settings,
                                            appearance->default_encoding);
    }
    if (!appearance->style_sheet) return;
    if (webkit_settings_get_enable_javascript(settings)) {
        WebKitUserScript *script = webkit_user_script_new_for_world(
            appearance->style_script, WEBKIT_USER_CONTENT_INJECT_ALL_FRAMES,
            WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START, kWorld, NULL, NULL);
        webkit_user_content_manager_add_script(content, script);
        webkit_user_script_unref(script);
    } else {
        WebKitUserStyleSheet *sheet = webkit_user_style_sheet_new(
            appearance->style_sheet, WEBKIT_USER_CONTENT_INJECT_ALL_FRAMES,
            WEBKIT_USER_STYLE_LEVEL_USER, NULL, NULL);
        webkit_user_content_manager_add_style_sheet(content, sheet);
        webkit_user_style_sheet_unref(sheet);
    }
}

/* Load pictures and frames with loading=lazy at once: nobody scrolls to them.
 * Before WebKitGTK 2.42 there is no setting for it. */
static void load_lazy(WebKitSettings *settings,
                      WebKitUserContentManager *content,
                      const WkScripts *scripts) {
#if WEBKIT_CHECK_VERSION(2, 42, 0)
    WebKitFeatureList *features = webkit_settings_get_all_features();
    for (gsize i = 0; i < webkit_feature_list_get_length(features); i++) {
        WebKitFeature *feature = webkit_feature_list_get(features, i);
        const char *name = webkit_feature_get_identifier(feature);
        if (!strcmp(name, "LazyImageLoadingEnabled") ||
            !strcmp(name, "LazyIframeLoadingEnabled")) {
            webkit_settings_set_feature_enabled(settings, feature, FALSE);
        }
    }
    webkit_feature_list_unref(features);

    /* It is for the scripts of the page. */
    if (!scripts->enable_javascript) return;
    WebKitUserScript *script = webkit_user_script_new(
        scripts->loading_property, WEBKIT_USER_CONTENT_INJECT_ALL_FRAMES,
        WEBKIT_USER_SCRIPT_INJECT_AT_DOCUMENT_START, NULL, NULL);
    webkit_user_content_manager_add_script(content, script);
    webkit_user_script_unref(script);
#endif
}

/* ── Scripts ─────────────────────────────────────────────────────────────── */

#if WEBKIT_CHECK_VERSION(2, 40, 0)
typedef struct {
    GMainLoop *loop;
    char      *answer;
    /* What the script threw. */
    char      *error;
} AnswerCtx;

static void on_answer(GObject *src, GAsyncResult *res, gpointer data) {
    AnswerCtx *ctx = data;
    GError    *err = NULL;
    JSCValue *value = webkit_web_view_evaluate_javascript_finish(
        WEBKIT_WEB_VIEW(src), res, &err);
    if (value) {
        if (jsc_value_is_string(value)) ctx->answer = jsc_value_to_string(value);
        g_object_unref(value);
    }
    /* Other errors say that the value of the script cannot be handed over. */
    if (g_error_matches(err, WEBKIT_JAVASCRIPT_ERROR,
                        WEBKIT_JAVASCRIPT_ERROR_SCRIPT_FAILED)) {
        ctx->error = g_strdup(err->message);
    }
    g_clear_error(&err);
    g_main_loop_quit(ctx->loop);
}

/* Evaluate a script in a world, which is NULL for that of the page.  Gives the
 * string it returns, to be freed, or NULL if it returns something else.
 * out_error gets what it threw, to be freed, or NULL; it may be NULL itself. */
static char *evaluate_in(WebKitWebView *wv, GMainLoop *loop, const char *world,
                         const char *script, char **out_error) {
    AnswerCtx ctx = { .loop = loop, .answer = NULL, .error = NULL };
    webkit_web_view_evaluate_javascript(wv, script, -1, world, NULL, NULL,
                                        on_answer, &ctx);
    g_main_loop_run(loop);
    if (out_error) {
        *out_error = ctx.error;
    } else {
        g_free(ctx.error);
    }
    return ctx.answer;
}

/* The same in our world. */
static char *evaluate(WebKitWebView *wv, GMainLoop *loop, const char *script) {
    return evaluate_in(wv, loop, kWorld, script, NULL);
}
#endif

/* A page that loads, or has loaded. */
typedef struct {
    WebKitWebView *wv;
    GMainLoop     *loop;
    LoadCtx        load;
    LoginCtx       login;
    gulong         login_handler;
    /* The process that runs the page has ended.  Nothing will happen any more. */
    gboolean       crashed;
} LoadingPage;

static void on_process_terminated(WebKitWebView *wv,
                                  WebKitWebProcessTerminationReason reason,
                                  gpointer data) {
    LoadingPage *page = data;
    page->crashed = TRUE;
    if (!page->load.done) end_load(&page->load);
}

/* Whether or not it has loaded. */
static void close_page(LoadingPage *page) {
    WebKitWebView *wv = page->wv;
    if (page->load.timer) g_source_remove(page->load.timer);
    g_signal_handlers_disconnect_by_data(wv, &page->load);
    g_signal_handlers_disconnect_by_data(wv, &page->login);
    g_signal_handlers_disconnect_by_data(wv, page);
    GtkWidget *window = gtk_widget_get_toplevel(GTK_WIDGET(wv));
    if (window != GTK_WIDGET(wv)) gtk_widget_destroy(window);
    g_object_unref(wv);
    g_main_loop_unref(page->loop);
}

static int page_crashed(void) {
    snprintf(wk_err_buf, sizeof(wk_err_buf),
             "the process that renders the page ended");
    return WK_ERR_RENDER;
}

static void pause_for(GMainLoop *loop, int milliseconds) {
    if (milliseconds <= 0) return;
    g_timeout_add((guint)milliseconds, js_delay_done, loop);
    g_main_loop_run(loop);
}

/* Adds a line to `errors` for each script that failed. */
static int after_load(LoadingPage *page, const WkScripts *scripts,
                      GString *errors) {
    WebKitWebView *wv   = page->wv;
    GMainLoop     *loop = page->loop;
    /* Another page may have been printed since this one was loaded. */
    gboolean is_ready_later = *scripts->run_scripts || scripts->window_status;
#if WEBKIT_CHECK_VERSION(2, 40, 0)
    for (const char *const *script = scripts->run_scripts; *script; script++) {
        char *error = NULL;
        g_free(evaluate_in(wv, loop, NULL, *script, &error));
        if (error) {
            g_strdelimit(error, "\r\n", ' ');
            g_string_append_printf(errors, "%s\n", error);
            g_free(error);
        }
        if (page->crashed) return page_crashed();
    }
    /* For as long as it takes, as in the original. */
    gboolean is_ready = scripts->window_status == NULL;
    while (!is_ready) {
        char *status = evaluate_in(wv, loop, NULL, "window.status", NULL);
        is_ready = !g_strcmp0(status, scripts->window_status);
        g_free(status);
        if (page->crashed) return page_crashed();
        if (!is_ready) pause_for(loop, 50);
    }
#else
    if (*scripts->run_scripts || scripts->window_status) {
        snprintf(wk_err_buf, sizeof(wk_err_buf),
                 "--run-script and --window-status need WebKitGTK 2.40 or newer");
        return WK_ERR_RENDER;
    }
#endif
    gint64 now      = g_get_monotonic_time();
    gint64 ready_at = is_ready_later ? now : page->load.done_at;
    pause_for(loop, scripts->js_delay_ms - (int)((now - ready_at) / 1000));
    return page->crashed ? page_crashed() : WK_OK;
}

/* ── Local files ─────────────────────────────────────────────────────────── */

typedef struct {
    GMainLoop               *loop;
    WebKitUserContentFilter *filter;
    char                     msg[1024];
} FilterCtx;

static void on_filter_saved(GObject *src, GAsyncResult *res, gpointer data) {
    FilterCtx *ctx = data;
    GError    *err = NULL;
    ctx->filter = webkit_user_content_filter_store_save_finish(
        WEBKIT_USER_CONTENT_FILTER_STORE(src), res, &err);
    if (err) {
        snprintf(ctx->msg, sizeof(ctx->msg), "%s", err->message);
        g_error_free(err);
    }
    g_main_loop_quit(ctx->loop);
}

/* Make WebKit follow the rules of a content blocker.  They are compiled into a
 * file, which is not needed any more once the page has them. */
static int add_content_rules(WebKitUserContentManager *content, GMainLoop *loop,
                             const char *rules) {
    FilterCtx ctx = { .loop = loop, .filter = NULL };
    ctx.msg[0] = '\0';
    GError *err       = NULL;
    char   *directory = g_dir_make_tmp("wkhtmltopdf-XXXXXX", &err);
    if (!directory) {
        snprintf(ctx.msg, sizeof(ctx.msg), "%s", err->message);
        g_error_free(err);
    } else {
        WebKitUserContentFilterStore *store =
            webkit_user_content_filter_store_new(directory);
        GBytes *source = g_bytes_new(rules, strlen(rules));
        webkit_user_content_filter_store_save(store, "wkhtmltopdf", source,
                                              NULL, on_filter_saved, &ctx);
        g_main_loop_run(loop);
        g_bytes_unref(source);
        g_object_unref(store);

        GDir *files = g_dir_open(directory, 0, NULL);
        const char *name;
        while (files && (name = g_dir_read_name(files))) {
            char *path = g_build_filename(directory, name, NULL);
            unlink(path);
            g_free(path);
        }
        if (files) g_dir_close(files);
        rmdir(directory);
        g_free(directory);
    }
    if (!ctx.filter) {
        snprintf(wk_err_buf, sizeof(wk_err_buf),
                 "could not block local files: %s", ctx.msg);
        return WK_ERR_RENDER;
    }
    webkit_user_content_manager_add_filter(content, ctx.filter);
    webkit_user_content_filter_unref(ctx.filter);
    return WK_OK;
}

/* ── Requests ────────────────────────────────────────────────────────────── */

typedef struct {
    GMainLoop *loop;
    GError    *err;
} CookieCtx;

static void on_cookie_added(GObject *src, GAsyncResult *res, gpointer data) {
    CookieCtx *ctx = data;
    webkit_cookie_manager_add_cookie_finish(WEBKIT_COOKIE_MANAGER(src), res,
                                            &ctx->err);
    g_main_loop_quit(ctx->loop);
}

/* Load everything through the proxy. */
static void set_proxy(WebKitWebContext *context, const WkProxy *proxy) {
    if (!proxy->url) return;
    char *url = g_strdup(proxy->url);
    if (proxy->is_socks && proxy->username) {
        /* Nobody asks for it later.  One of HTTP does: see on_authenticate. */
        char *username = g_uri_escape_string(proxy->username, NULL, FALSE);
        char *password = g_uri_escape_string(proxy->password, NULL, FALSE);
        g_free(url);
        url = g_strdup_printf("socks5://%s:%s@%s", username, password,
                              proxy->url + strlen("socks5://"));
        g_free(password);
        g_free(username);
    }
    WebKitNetworkProxySettings *settings =
        webkit_network_proxy_settings_new(url, proxy->bypass);
#if WEBKIT_CHECK_VERSION(2, 32, 0)
    webkit_website_data_manager_set_network_proxy_settings(
        webkit_web_context_get_website_data_manager(context),
        WEBKIT_NETWORK_PROXY_MODE_CUSTOM, settings);
#else
    webkit_web_context_set_network_proxy_settings(
        context, WEBKIT_NETWORK_PROXY_MODE_CUSTOM, settings);
#endif
    webkit_network_proxy_settings_free(settings);
    g_free(url);
}

static int add_cookies(WebKitWebView *wv, GMainLoop *loop,
                       const WkRequests *requests) {
    WebKitCookieManager *manager = webkit_web_context_get_cookie_manager(
        webkit_web_view_get_context(wv));
    for (const char *const *cookie = requests->cookies; *cookie; cookie += 2) {
        for (const char *const *host = requests->hosts; *host; host++) {
            SoupCookie *new = soup_cookie_new(cookie[0], cookie[1], *host, "/",
                                              -1);
            CookieCtx ctx = { .loop = loop, .err = NULL };
            webkit_cookie_manager_add_cookie(manager, new, NULL,
                                             on_cookie_added, &ctx);
            g_main_loop_run(loop);
            soup_cookie_free(new);
            if (ctx.err) {
                snprintf(wk_err_buf, sizeof(wk_err_buf),
                         "WebKit did not take the cookie %s: %s", cookie[0],
                         ctx.err->message);
                g_error_free(ctx.err);
                return WK_ERR_RENDER;
            }
        }
    }
    return WK_OK;
}

/* Ask for the page. */
static void load_request(WebKitWebView *wv, const char *url,
                         const WkRequests *requests) {
    WebKitURIRequest *request = webkit_uri_request_new(url);
    /* It is NULL for URLs that are not those of a server. */
    SoupMessageHeaders *headers = webkit_uri_request_get_http_headers(request);
    for (const char *const *header = requests->headers; headers && *header;
         header += 2) {
        soup_message_headers_replace(headers, header[0], header[1]);
    }
    webkit_web_view_load_request(wv, request);
    g_object_unref(request);
}

/* Post a form to the page.  A request cannot have a body here, so a page with
 * the same URL does it. */
static void post_form(WebKitWebView *wv, LoadCtx *ctx, const char *url,
                      const char *script) {
#if WEBKIT_CHECK_VERSION(2, 40, 0)
    WebKitSettings *settings = webkit_web_view_get_settings(wv);
    gboolean enable_javascript = webkit_settings_get_enable_javascript(settings);
    webkit_settings_set_enable_javascript(settings, TRUE);
    webkit_web_view_load_html(wv, "<!DOCTYPE html>", url);
    g_main_loop_run(ctx->loop);
    if (ctx->failed) return;

    ctx->done      = FALSE;
    ctx->committed = FALSE;
    char *error = NULL;
    g_free(evaluate_in(wv, ctx->loop, kWorld, script, &error));
    webkit_settings_set_enable_javascript(settings, enable_javascript);
    if (error) {
        snprintf(ctx->msg, sizeof(ctx->msg), "could not post: %s", error);
        ctx->failed = TRUE;
        ctx->done   = TRUE;
        g_free(error);
    }
#else
    snprintf(ctx->msg, sizeof(ctx->msg),
             "--post and --post-file need WebKitGTK 2.40 or newer");
    ctx->failed = TRUE;
    ctx->done   = TRUE;
#endif
}

/* ── What came of the page ───────────────────────────────────────────────── */

typedef struct {
    GMainLoop *loop;
    guchar    *data;
    gsize      length;
} DataCtx;

static void on_resource_data(GObject *src, GAsyncResult *res, gpointer data) {
    DataCtx *ctx = data;
    ctx->data = webkit_web_resource_get_data_finish(WEBKIT_WEB_RESOURCE(src),
                                                    res, &ctx->length, NULL);
    g_main_loop_quit(ctx->loop);
}

/* Whether a response is a page in HTML that is as long as it says it is: not a
 * compressed one, which has the length before that. */
static gboolean has_length(WebKitURIResponse *response) {
    SoupMessageHeaders *headers = webkit_uri_response_get_http_headers(response);
    return headers && webkit_uri_response_get_content_length(response) > 0 &&
           !soup_message_headers_get_one(headers, "Content-Encoding") &&
           !g_strcmp0(webkit_uri_response_get_mime_type(response), "text/html");
}

/* Whether all of the page is there.  WebKit says nothing when the server hangs up
 * before its end, or sends nothing but an error. */
static gboolean is_complete(WebKitWebView *wv, GMainLoop *loop) {
    WebKitWebResource *page = webkit_web_view_get_main_resource(wv);
    WebKitURIResponse *response =
        page ? webkit_web_resource_get_response(page) : NULL;
    if (!response) return TRUE;
    gboolean is_error = webkit_uri_response_get_status_code(response) >= 400;
    if (!is_error && !has_length(response)) return TRUE;
    DataCtx ctx = { .loop = loop, .data = NULL, .length = 0 };
    webkit_web_resource_get_data(page, NULL, on_resource_data, &ctx);
    g_main_loop_run(loop);
    /* It gives a NUL for nothing. */
    gboolean is_empty =
        ctx.length == 0 || (ctx.length == 1 && ctx.data[0] == '\0');
    gboolean is_cut =
        ctx.data && has_length(response) &&
        ctx.length < webkit_uri_response_get_content_length(response);
    g_free(ctx.data);
    if (is_cut) {
        snprintf(wk_err_buf, sizeof(wk_err_buf),
                 "the connection ended before the page did");
    }
    return !is_cut && !(is_error && is_empty);
}

/* Say what the server answered.  The page can have gone elsewhere since it was
 * loaded. */
static void give_answer(WebKitWebView *wv, WkAnswer *out_answer) {
    WebKitWebResource *page = webkit_web_view_get_main_resource(wv);
    WebKitURIResponse *response =
        page ? webkit_web_resource_get_response(page) : NULL;
    if (!response) return;
    free(out_answer->url);
    out_answer->status = (int)webkit_uri_response_get_status_code(response);
    out_answer->url    = strdup(webkit_uri_response_get_uri(response));
}

/* Start to load a page.  close_page has to close it, unless this fails.
 *
 * The view gets its size from an off-screen window.
 * is_transparent leaves out the white behind the page.
 * css is a style sheet to add to the page, or NULL.
 * content_rules is the one of WkPdfOptions.
 * requests and appearance are those of WkPdfOptions.  requests have to stay until the
 * page is closed.
 * resources gets the WebKitWebResources of the page by URL, or is NULL.
 * beside is a view with the same requests to share processes with, or NULL. */
static int start_load(LoadingPage *page,
                      const char *url, int width, int height,
                      const WkScripts *scripts, gboolean is_transparent,
                      const char *css,
                      const char *content_rules,
                      const WkRequests *requests,
                      const WkAppearance *appearance,
                      GHashTable *resources, WebKitWebView *beside) {
    int rc = ensure_gtk();
    if (rc != WK_OK) return rc;

    GMainLoop *loop = g_main_loop_new(NULL, FALSE);

    WebKitUserContentManager *content = webkit_user_content_manager_new();
    if (css) add_style(content, css);
    if (content_rules) {
        rc = add_content_rules(content, loop, content_rules);
        if (rc != WK_OK) {
            g_object_unref(content);
            g_main_loop_unref(loop);
            return rc;
        }
    }
    WebKitWebView *wv;
    if (beside) {
        wv = WEBKIT_WEB_VIEW(
            g_object_new(WEBKIT_TYPE_WEB_VIEW, "related-view", beside,
                         "user-content-manager", content, NULL));
    } else {
        /* A context of its own, so that no cookies and passwords are left for
         * the next page. */
        WebKitWebContext *context = webkit_web_context_new_ephemeral();
        set_proxy(context, &requests->proxy);
        wv = WEBKIT_WEB_VIEW(
            g_object_new(WEBKIT_TYPE_WEB_VIEW, "web-context", context,
                         "user-content-manager", content, NULL));
        g_object_unref(context);
    }
    g_object_unref(content);
    g_object_ref_sink(wv);
    WebKitSettings *settings = webkit_web_view_get_settings(wv);
    const gboolean enable_javascript = scripts->enable_javascript != 0;
    webkit_settings_set_enable_javascript(settings, enable_javascript);
    /* Without them nothing of the page can run while a script of ours does:
     * see use_screen_styles. */
    webkit_settings_set_enable_javascript_markup(settings, enable_javascript);
    apply_appearance(settings, content, appearance);
    load_lazy(settings, content, scripts);
    follow_parts(wv);
    if (resources) {
        g_signal_connect(wv, "resource-load-started",
                         G_CALLBACK(on_resource_load_started), resources);
    }

    if (is_transparent) {
        const GdkRGBA nothing = { 0, 0, 0, 0 };
        webkit_web_view_set_background_color(wv, &nothing);
    }

    GtkWidget *window = gtk_offscreen_window_new();
    gtk_widget_set_size_request(GTK_WIDGET(wv), width, height);
    gtk_container_add(GTK_CONTAINER(window), GTK_WIDGET(wv));
    gtk_widget_show_all(window);

    *page = (LoadingPage){ .wv = wv, .loop = loop };
    rc = add_cookies(wv, loop, requests);
    if (rc != WK_OK) {
        close_page(page);
        return rc;
    }

    LoadCtx *ctx = &page->load;
    ctx->loop         = loop;
    ctx->blocks_files = content_rules != NULL;

    g_signal_connect(wv, "load-changed",
                     G_CALLBACK(on_load_changed), ctx);
    g_signal_connect(wv, "load-failed",
                     G_CALLBACK(on_load_failed), ctx);
    g_signal_connect(wv, "web-process-terminated",
                     G_CALLBACK(on_process_terminated), page);
    g_signal_connect(wv, "script-dialog",
                     G_CALLBACK(on_script_dialog), NULL);

    page->login.requests = requests;
    page->login.load     = ctx;
    page->login_handler  = g_signal_connect(
        wv, "authenticate", G_CALLBACK(on_authenticate), &page->login);

    ctx->timer = g_timeout_add_seconds(60, load_timeout, ctx);

    /* Normalise bare paths to file:// URLs. */
    if (strncmp(url, "http://", 7) != 0 &&
        strncmp(url, "https://", 8) != 0 &&
        strncmp(url, "file://", 7) != 0) {
        char abs[PATH_MAX];
        if (realpath(url, abs)) {
            char file_url[PATH_MAX + 8];
            snprintf(file_url, sizeof(file_url), "file://%s", abs);
            webkit_web_view_load_uri(wv, file_url);
        } else {
            char file_url[PATH_MAX + 8];
            snprintf(file_url, sizeof(file_url), "file://%s", url);
            webkit_web_view_load_uri(wv, file_url);
        }
    } else if (requests->form_script) {
        post_form(wv, ctx, url, requests->form_script);
    } else {
        load_request(wv, url, requests);
    }

    return WK_OK;
}

/* Wait for the page, and for its scripts.
 *
 * out_script_errors and out_answer are those of wk_print_pdf. */
static int finish_load(LoadingPage *page, const WkScripts *scripts,
                       const WkAppearance *appearance,
                       char **out_script_errors, WkAnswer *out_answer) {
    WebKitWebView *wv    = page->wv;
    GMainLoop     *loop  = page->loop;
    LoginCtx      *login = &page->login;

    if (!page->load.done) g_main_loop_run(loop);
    give_answer(wv, out_answer);

    if (page->load.failed) {
        snprintf(wk_err_buf, sizeof(wk_err_buf), "%s", page->load.msg);
        if (login->failed) out_answer->status = login->status;
        return WK_ERR_LOAD;
    }
    if (page->crashed) return page_crashed();
    if (!is_complete(wv, loop)) return WK_ERR_LOAD;

    GString *errors = g_string_new(NULL);
    int rc = after_load(page, scripts, errors);
    g_signal_handler_disconnect(wv, page->login_handler);
    g_signal_connect(wv, "authenticate", G_CALLBACK(on_later_authenticate),
                     NULL);
    give_answer(wv, out_answer);
    if (rc == WK_OK && login->failed) {
        snprintf(wk_err_buf, sizeof(wk_err_buf), "%s", login->msg);
        out_answer->status = login->status;
        rc = WK_ERR_LOAD;
    }
    if (rc == WK_OK && errors->len > 0) {
        *out_script_errors = strdup(errors->str);
    }
    g_string_free(errors, TRUE);
#if WEBKIT_CHECK_VERSION(2, 40, 0)
    if (rc == WK_OK && appearance->style_script && scripts->enable_javascript) {
        /* The page may have thrown it away. */
        g_free(evaluate(wv, loop, appearance->style_script));
    }
#endif
    return rc;
}

/* ── Screen styles ───────────────────────────────────────────────────────── */

#if WEBKIT_CHECK_VERSION(2, 40, 0)
/* The answer to a page that asks for a style sheet, to be freed: see
 * screen_styles.js. */
static char *load_style_sheet(GMainLoop *loop, GHashTable *resources,
                              const char *url) {
    WebKitWebResource *resource = g_hash_table_lookup(resources, url);
    WebKitURIResponse *response =
        resource ? webkit_web_resource_get_response(resource) : NULL;
    /* As strict as WebKit is with what comes from elsewhere. */
    if (!response ||
        g_strcmp0(webkit_uri_response_get_mime_type(response), "text/css")) {
        return g_strdup("screenStyles(null)");
    }
    DataCtx ctx = { .loop = loop, .data = NULL, .length = 0 };
    webkit_web_resource_get_data(resource, NULL, on_resource_data, &ctx);
    g_main_loop_run(loop);
    if (!ctx.data) return g_strdup("screenStyles(null)");

    const char *base = webkit_web_resource_get_uri(resource);
    char *text64 = g_base64_encode(ctx.data, ctx.length);
    char *base64 = g_base64_encode((const guchar *)base, strlen(base));
    char *call = g_strdup_printf("screenStyles('%s', '%s')", text64, base64);
    g_free(base64);
    g_free(text64);
    g_free(ctx.data);
    return call;
}
#endif

/* Make the page print with its screen styles, which WebKitGTK has no setting
 * for.  Gives a line for each URL that may still apply its print styles, or
 * NULL. */
static char *use_screen_styles(WebKitWebView *wv, GMainLoop *loop,
                               GHashTable *resources, const char *script) {
#if WEBKIT_CHECK_VERSION(2, 40, 0)
    char *unread = NULL;
    g_free(evaluate(wv, loop, script));
    char *call = g_strdup("screenStyles()");
    while (call) {
        char *answer = evaluate(wv, loop, call);
        g_clear_pointer(&call, g_free);
        if (!g_strcmp0(answer, "wait")) {
            g_timeout_add(20, js_delay_done, loop);
            g_main_loop_run(loop);
            call = g_strdup("screenStyles()");
        } else if (answer && g_str_has_prefix(answer, "load ")) {
            call = load_style_sheet(loop, resources, answer + strlen("load "));
        } else if (answer && g_str_has_prefix(answer, "done\n")) {
            unread = strdup(answer + strlen("done\n"));
        } else if (g_strcmp0(answer, "done")) {
            unread = strdup(webkit_web_view_get_uri(wv));
        }
        g_free(answer);
    }
    return unread;
#else
    return strdup(webkit_web_view_get_uri(wv));
#endif
}

/* What a script of ours returns, to be freed with free(), or NULL. */
static char *read_facts(WebKitWebView *wv, GMainLoop *loop, const char *script) {
#if WEBKIT_CHECK_VERSION(2, 40, 0)
    char *answer = evaluate(wv, loop, script);
    char *facts  = answer ? strdup(answer) : NULL;
    g_free(answer);
    return facts;
#else
    return NULL;
#endif
}

/* ── Size of the page ────────────────────────────────────────────────────── */

typedef struct {
    GMainLoop       *loop;
    gboolean         done;
    cairo_surface_t *surface;
    char             msg[1024];
} SnapCtx;

static void on_snapshot_ready(GObject *src, GAsyncResult *res, gpointer data) {
    SnapCtx *ctx = data;
    GError  *err = NULL;
    ctx->surface =
        webkit_web_view_get_snapshot_finish(WEBKIT_WEB_VIEW(src), res, &err);
    if (err) {
        snprintf(ctx->msg, sizeof(ctx->msg), "%s", err->message);
        g_error_free(err);
    }
    ctx->done = TRUE;
    g_main_loop_quit(ctx->loop);
}

static gboolean snap_timeout(gpointer data) {
    SnapCtx *ctx = data;
    snprintf(ctx->msg, sizeof(ctx->msg), "snapshot timed out (30 s)");
    ctx->done = TRUE;
    g_main_loop_quit(ctx->loop);
    return G_SOURCE_REMOVE;
}

/* Take a picture of the view or of all of the page.  NULL is an error. */
static cairo_surface_t *take_snapshot(WebKitWebView *wv, GMainLoop *loop,
                                      WebKitSnapshotRegion region) {
    SnapCtx ctx = { .loop = loop, .done = FALSE, .surface = NULL };
    ctx.msg[0] = '\0';

    guint timer = g_timeout_add_seconds(30, snap_timeout, &ctx);
    webkit_web_view_get_snapshot(wv, region, WEBKIT_SNAPSHOT_OPTIONS_NONE,
                                 NULL /* cancellable */,
                                 on_snapshot_ready, &ctx);
    g_main_loop_run(loop);
    g_source_remove(timer);

    if (ctx.surface && cairo_surface_status(ctx.surface) != CAIRO_STATUS_SUCCESS) {
        snprintf(ctx.msg, sizeof(ctx.msg), "%s",
                 cairo_status_to_string(cairo_surface_status(ctx.surface)));
        cairo_surface_destroy(ctx.surface);
        ctx.surface = NULL;
    }
    if (!ctx.surface) {
        snprintf(wk_err_buf, sizeof(wk_err_buf), "snapshot failed: %s",
                 ctx.msg[0] ? ctx.msg : "unknown error");
    }
    return ctx.surface;
}

#if WEBKIT_CHECK_VERSION(2, 40, 0)
typedef struct {
    GMainLoop *loop;
    int        width;
    int        height;
} SizeCtx;

static void on_size_ready(GObject *src, GAsyncResult *res, gpointer data) {
    SizeCtx *ctx = data;
    JSCValue *size = webkit_web_view_evaluate_javascript_finish(
        WEBKIT_WEB_VIEW(src), res, NULL);
    if (size) {
        JSCValue *width  = jsc_value_object_get_property_at_index(size, 0);
        JSCValue *height = jsc_value_object_get_property_at_index(size, 1);
        ctx->width  = jsc_value_to_int32(width);
        ctx->height = jsc_value_to_int32(height);
        g_object_unref(width);
        g_object_unref(height);
        g_object_unref(size);
    }
    g_main_loop_quit(ctx->loop);
}
#endif

/* Width and height of all of the page, which is at least as large as the
 * view. */
static int page_size(WebKitWebView *wv, GMainLoop *loop,
                     int *width, int *height) {
#if WEBKIT_CHECK_VERSION(2, 40, 0)
    if (webkit_settings_get_enable_javascript(webkit_web_view_get_settings(wv))) {
        SizeCtx ctx = { .loop = loop, .width = 0, .height = 0 };
        webkit_web_view_evaluate_javascript(wv, WK_PAGE_SIZE_SCRIPT, -1, NULL,
                                            NULL, NULL, on_size_ready, &ctx);
        g_main_loop_run(loop);
        if (ctx.width > 0 && ctx.height > 0) {
            *width  = ctx.width;
            *height = ctx.height;
            return WK_OK;
        }
        snprintf(wk_err_buf, sizeof(wk_err_buf),
                 "WebKit did not say how large the page is");
        return WK_ERR_RENDER;
    }
#endif
    /* Without JavaScript our own scripts do not run either.  This does not
     * tell whether the page can be scrolled sideways. */
    cairo_surface_t *page =
        take_snapshot(wv, loop, WEBKIT_SNAPSHOT_REGION_FULL_DOCUMENT);
    if (!page) return WK_ERR_RENDER;
    *width  = cairo_image_surface_get_width(page);
    *height = cairo_image_surface_get_height(page);
    cairo_surface_destroy(page);
    return WK_OK;
}

/* ═══════════════════════════════════════════════════════════════════════════
 * wk_open_pdf, wk_print_pdf — HTML → PDF via WebKitPrintOperation
 * ═══════════════════════════════════════════════════════════════════════════ */

typedef struct {
    GMainLoop *loop;
    gboolean   done;
    gboolean   ok;
    char       msg[1024];
} PrintCtx;

static void on_print_finished(WebKitPrintOperation *op, gpointer data) {
    PrintCtx *ctx = data;
    ctx->ok   = TRUE;
    ctx->done = TRUE;
    g_main_loop_quit(ctx->loop);
}

static void on_print_failed(WebKitPrintOperation *op, GError *err,
                             gpointer data) {
    PrintCtx *ctx = data;
    snprintf(ctx->msg, sizeof(ctx->msg), "%s",
             err ? err->message : "unknown print error");
    ctx->ok   = FALSE;
    ctx->done = TRUE;
    g_main_loop_quit(ctx->loop);
}

static gboolean print_timeout(gpointer data) {
    PrintCtx *ctx = data;
    snprintf(ctx->msg, sizeof(ctx->msg), "print operation timed out (120 s)");
    ctx->ok   = FALSE;
    ctx->done = TRUE;
    g_main_loop_quit(ctx->loop);
    return G_SOURCE_REMOVE;
}

struct WkPdfPage {
    WkPdfOptions opts;
    LoadingPage  loading;
    /* By URL: see use_screen_styles. */
    GHashTable  *resources;
};

int wk_open_pdf(const char *url, const WkPdfOptions *opts,
                const WkPdfPage *beside, WkPdfPage **out_page) {
    wk_err_buf[0] = '\0';
    *out_page = NULL;

    WkPdfPage *page = g_new0(WkPdfPage, 1);
    page->opts      = *opts;
    page->resources =
        g_hash_table_new_full(g_str_hash, g_str_equal, g_free, g_object_unref);
    opts = &page->opts;
    /* On screen the page is as wide as it will be on paper.  Its scripts and
     * media queries look at that, the latter also when it prints. */
    int rc = start_load(&page->loading, url, opts->view_width, opts->view_height,
                        &opts->scripts,
                        /* The paper is white already.  Headers and footers are
                         * printed on their own, and would cover the page. */
                        TRUE, opts->paper.css, opts->content_rules,
                        &opts->requests, &opts->appearance, page->resources,
                        beside ? beside->loading.wv : NULL);
    if (rc != WK_OK) {
        g_hash_table_unref(page->resources);
        g_free(page);
        return rc;
    }
    *out_page = page;
    return WK_OK;
}

void wk_close_pdf(WkPdfPage *page) {
    g_signal_handlers_disconnect_by_data(page->loading.wv, page->resources);
    close_page(&page->loading);
    g_hash_table_unref(page->resources);
    g_free(page);
}

int wk_print_pdf(WkPdfPage *page,
                 unsigned char **out_data, size_t *out_len,
                 int *out_is_wide, char **out_facts, char **out_unread,
                 char **out_script_errors, WkAnswer *out_answer) {
    wk_err_buf[0] = '\0';
    *out_answer = (WkAnswer){ 0, NULL, NULL, 0 };
    *out_is_wide = 0;
    *out_facts = NULL;
    *out_unread = NULL;
    *out_script_errors = NULL;

    const WkPdfOptions *opts = &page->opts;
    WebKitWebView      *wv   = page->loading.wv;
    GMainLoop          *loop = page->loading.loop;
    int rc = finish_load(&page->loading, &opts->scripts, &opts->appearance,
                         out_script_errors, out_answer);
    if (rc != WK_OK) return rc;

    /* Where scripts are disabled ours do not run either. */
    WebKitSettings *settings = webkit_web_view_get_settings(wv);
    webkit_settings_set_enable_javascript(settings, TRUE);
    char *unread = NULL;
    if (!opts->print_media_type) {
        unread = use_screen_styles(wv, loop, page->resources,
                                   opts->screen_styles);
    }
    char *facts = read_facts(wv, loop, opts->page_facts);
    webkit_settings_set_enable_javascript(settings,
                                          opts->scripts.enable_javascript != 0);

    /* ── Paper ───────────────────────────────────────────────────────── */
    const WkPaper *paper = &opts->paper;
    if (opts->wide_from > 0) {
        int page_width, page_height;
        rc = page_size(wv, loop, &page_width, &page_height);
        if (rc != WK_OK) {
            free(facts);
            free(unread);
            return rc;
        }
        if (page_width > opts->wide_from) {
            paper = &opts->wide_paper;
            *out_is_wide = 1;
            WebKitUserContentManager *content =
                webkit_web_view_get_user_content_manager(wv);
            add_style(content, paper->css);
        }
    }

    /* Create temp file path for the PDF output. */
    char tmp_path[] = "/tmp/wk_pdf_XXXXXX";
    int fd = mkstemp(tmp_path);
    if (fd < 0) {
        snprintf(wk_err_buf, sizeof(wk_err_buf), "mkstemp failed");
        free(facts);
        free(unread);
        return WK_ERR_IO;
    }
    close(fd);

    char output_uri[PATH_MAX + 8];
    snprintf(output_uri, sizeof(output_uri), "file://%s", tmp_path);

    /* ── Configure print settings ────────────────────────────────────── */
    GtkPrintSettings *ps = gtk_print_settings_new();
    gtk_print_settings_set_printer(ps, "Print to File");
    gtk_print_settings_set(ps, GTK_PRINT_SETTINGS_OUTPUT_FILE_FORMAT, "pdf");
    gtk_print_settings_set(ps, GTK_PRINT_SETTINGS_OUTPUT_URI, output_uri);

    /* Page setup. */
    GtkPageSetup *page_setup = gtk_page_setup_new();
    GtkPaperSize *paper_size = gtk_paper_size_new_custom(
        "custom", "Custom", paper->width_mm, paper->height_mm, GTK_UNIT_MM);
    gtk_page_setup_set_paper_size(page_setup, paper_size);
    gtk_page_setup_set_top_margin(page_setup, paper->margin_top_mm,
                                  GTK_UNIT_MM);
    gtk_page_setup_set_bottom_margin(page_setup, paper->margin_bottom_mm,
                                     GTK_UNIT_MM);
    gtk_page_setup_set_left_margin(page_setup, paper->margin_left_mm,
                                   GTK_UNIT_MM);
    gtk_page_setup_set_right_margin(page_setup, paper->margin_right_mm,
                                    GTK_UNIT_MM);

    /* ── Print operation ─────────────────────────────────────────────── */
    WebKitPrintOperation *print_op = webkit_print_operation_new(wv);
    webkit_print_operation_set_print_settings(print_op, ps);
    webkit_print_operation_set_page_setup(print_op, page_setup);

    PrintCtx pctx = { .loop = loop, .done = FALSE, .ok = FALSE };
    pctx.msg[0] = '\0';

    g_signal_connect(print_op, "finished",
                     G_CALLBACK(on_print_finished), &pctx);
    g_signal_connect(print_op, "failed",
                     G_CALLBACK(on_print_failed), &pctx);

    guint ptimer = g_timeout_add_seconds(120, print_timeout, &pctx);

    /* Print headlessly (no dialog). */
    webkit_print_operation_print(print_op);
    g_main_loop_run(loop);
    g_source_remove(ptimer);

    /* ── Read the output file ────────────────────────────────────────── */
    int result = WK_OK;
    if (pctx.ok) {
        FILE *f = fopen(tmp_path, "rb");
        if (f) {
            fseek(f, 0, SEEK_END);
            long sz = ftell(f);
            fseek(f, 0, SEEK_SET);
            if (sz > 0) {
                *out_data = (unsigned char *)malloc((size_t)sz);
                if (*out_data) {
                    *out_len = fread(*out_data, 1, (size_t)sz, f);
                } else {
                    snprintf(wk_err_buf, sizeof(wk_err_buf),
                             "malloc failed (%ld bytes)", sz);
                    result = WK_ERR_IO;
                }
            } else {
                snprintf(wk_err_buf, sizeof(wk_err_buf),
                         "WebKit produced an empty PDF");
                result = WK_ERR_RENDER;
            }
            fclose(f);
        } else {
            snprintf(wk_err_buf, sizeof(wk_err_buf),
                     "could not open PDF temp file: %s", tmp_path);
            result = WK_ERR_IO;
        }
    } else {
        snprintf(wk_err_buf, sizeof(wk_err_buf),
                 "print failed: %s", pctx.msg);
        result = WK_ERR_RENDER;
    }

    /* ── Cleanup ─────────────────────────────────────────────────────── */
    unlink(tmp_path);
    g_object_unref(print_op);
    gtk_paper_size_free(paper_size);
    g_object_unref(page_setup);
    g_object_unref(ps);
    if (result == WK_OK) out_answer->missing_parts = copy_missing_parts(wv);

    if (result == WK_OK) {
        *out_facts  = facts;
        *out_unread = unread;
    } else {
        free(facts);
        free(unread);
    }
    return result;
}

/* ═══════════════════════════════════════════════════════════════════════════
 * wk_render_png — HTML → PNG via WebKit snapshot API
 * ═══════════════════════════════════════════════════════════════════════════ */

/* Cairo-write-to-buffer callback. */
typedef struct {
    unsigned char *buf;
    size_t         len;
    size_t         cap;
} PngBuf;

static cairo_status_t png_write_cb(void *closure, const unsigned char *data,
                                   unsigned int length) {
    PngBuf *pb = closure;
    size_t needed = pb->len + length;
    if (needed > pb->cap) {
        size_t newcap = pb->cap ? pb->cap * 2 : 65536;
        if (newcap < needed) newcap = needed;
        unsigned char *tmp = realloc(pb->buf, newcap);
        if (!tmp) return CAIRO_STATUS_NO_MEMORY;
        pb->buf = tmp;
        pb->cap = newcap;
    }
    memcpy(pb->buf + pb->len, data, length);
    pb->len += length;
    return CAIRO_STATUS_SUCCESS;
}

/* Resize the view, and wait until the page is laid out for it: that happens in
 * another process, which gets the size some time later. */
static int resize_view(WebKitWebView *wv, GMainLoop *loop,
                       int width, int height) {
    gtk_widget_set_size_request(GTK_WIDGET(wv), width, height);
    for (int attempt = 0; attempt < 200; attempt++) {
        g_timeout_add(20, js_delay_done, loop);
        g_main_loop_run(loop);

        cairo_surface_t *view =
            take_snapshot(wv, loop, WEBKIT_SNAPSHOT_REGION_VISIBLE);
        if (!view) return WK_ERR_RENDER;
        gboolean is_resized =
            cairo_image_surface_get_width(view) == width &&
            cairo_image_surface_get_height(view) == height;
        cairo_surface_destroy(view);
        if (is_resized) return WK_OK;
    }
    snprintf(wk_err_buf, sizeof(wk_err_buf),
             "WebKit did not lay the page out for %d x %d pixels",
             width, height);
    return WK_ERR_RENDER;
}

/* Give the view the size of the picture, and say what that is. */
static int fit_view(WebKitWebView *wv, GMainLoop *loop, gboolean smart_width,
                    gboolean whole_page, int *width, int *height) {
    int page_width, page_height;
    int rc = page_size(wv, loop, &page_width, &page_height);
    if (rc != WK_OK) return rc;
    if (smart_width && page_width > *width) {
        *width = page_width;
        rc = resize_view(wv, loop, *width, *height);
        if (rc != WK_OK) return rc;
        rc = page_size(wv, loop, &page_width, &page_height);
        if (rc != WK_OK) return rc;
    }
    if (!whole_page) return WK_OK;

    /* As high as the page, unless that makes the page higher: something in it
     * is as high as the view then, and would push the rest out. */
    *height = page_height;
    rc = resize_view(wv, loop, *width, *height);
    if (rc != WK_OK) return rc;
    rc = page_size(wv, loop, &page_width, &page_height);
    if (rc != WK_OK || page_height <= *height) return rc;

    rc = resize_view(wv, loop, *width, WK_SCREEN_HEIGHT);
    if (rc != WK_OK) return rc;
    return page_size(wv, loop, &page_width, height);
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
    wk_err_buf[0] = '\0';
    *out_answer = (WkAnswer){ 0, NULL, NULL, 0 };
    *out_script_errors = NULL;

    /* Low at first, as the original does it: a page is not lower than its
     * view. */
    int width  = viewport_width;
    int height = viewport_height > 0 ? viewport_height : 10;

    LoadingPage loading;
    int rc = start_load(&loading, url, width, height, scripts, FALSE,
                        WK_HIDE_SCROLL_BARS, content_rules, requests, appearance,
                        NULL, NULL);
    if (rc != WK_OK) return rc;
    WebKitWebView *wv   = loading.wv;
    GMainLoop     *loop = loading.loop;
    rc = finish_load(&loading, scripts, appearance, out_script_errors,
                     out_answer);
    if (rc != WK_OK) {
        close_page(&loading);
        return rc;
    }

    rc = fit_view(wv, loop, smart_width != 0, viewport_height <= 0,
                  &width, &height);
    cairo_surface_t *page = NULL;
    if (rc == WK_OK) {
        page = take_snapshot(wv, loop, WEBKIT_SNAPSHOT_REGION_FULL_DOCUMENT);
        if (!page) rc = WK_ERR_RENDER;
    }
    if (rc == WK_OK) out_answer->missing_parts = copy_missing_parts(wv);
    close_page(&loading);
    if (rc != WK_OK) return rc;

    /* The page can be larger than the picture. */
    cairo_surface_t *picture =
        cairo_image_surface_create(CAIRO_FORMAT_RGB24, width, height);
    cairo_t *cr = cairo_create(picture);
    cairo_set_source_rgb(cr, 1, 1, 1);
    cairo_paint(cr);
    cairo_set_source_surface(cr, page, 0, 0);
    cairo_paint(cr);
    cairo_destroy(cr);
    cairo_surface_destroy(page);

    /* Encode cairo_surface_t → PNG in memory. */
    PngBuf pb = { .buf = NULL, .len = 0, .cap = 0 };
    cairo_status_t cs =
        cairo_surface_write_to_png_stream(picture, png_write_cb, &pb);
    cairo_surface_destroy(picture);

    if (cs != CAIRO_STATUS_SUCCESS || !pb.buf) {
        free(pb.buf);
        snprintf(wk_err_buf, sizeof(wk_err_buf),
                 "PNG encoding failed: %s", cairo_status_to_string(cs));
        return WK_ERR_RENDER;
    }

    *out_data = pb.buf;
    *out_len  = pb.len;
    return WK_OK;
}
