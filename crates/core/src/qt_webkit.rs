//! Bindings to the Qt WebEngine rendering backend.
//!
//! This module is compiled only when the `qt-webkit` Cargo feature is enabled.
//! It is the `cxx` bridge to the C++ implementation in `webkit_renderer.cpp`;
//! [`crate::HeadlessRenderer`] is the safe interface the rest of the port uses.
//!
//! Qt 6 with the `WebEngineWidgets` module must be installed on the build host.

use crate::file_access::FileGuard;
use crate::load_error::LoadError;
use crate::proxy::{ProxyServer, LOGIN_URL};
use crate::renderer::RenderError;
use crate::requests::{Host, Requests};

#[cxx::bridge(namespace = "wkhtmltopdf")]
mod ffi {
    extern "Rust" {
        type FileGuard;

        /// Whether the page may load this URL.
        fn allows(self: &FileGuard, url: &str) -> bool;

        type Requests;

        /// Whether the host of this URL may get the cookies, the password and the
        /// headers.
        fn trusts(self: &Requests, url: &str) -> bool;

        type QtPages;

        fn count(self: &QtPages) -> usize;
        fn request(self: &QtPages, index: usize) -> &QtPageRequest;
        fn files(self: &QtPages, index: usize) -> &FileGuard;
        fn requests(self: &QtPages, index: usize) -> &Requests;
    }

    /// A cookie or a header.
    struct QtPair {
        name: String,
        value: String,
    }

    /// What goes along with the requests of the page: see `requests.rs`.
    struct QtRequests {
        /// The domains that get the cookies.
        cookie_domains: Vec<String>,
        cookies: Vec<QtPair>,
        /// All of them as a header, to send without the store for cookies, or empty.
        cookie_header: String,
        /// Whether to do that for everything.  Chromium does not send the cookies of
        /// a server to it when a local page asks.
        sends_cookie_header: bool,
        headers: Vec<QtPair>,
        /// Send `headers` with everything, and not only with the page itself.
        repeat_headers: bool,
        has_login: bool,
        username: String,
        password: String,
        /// Whether to post to the page, and what.
        is_post: bool,
        post_headers: Vec<QtPair>,
        body: Vec<u8>,
        has_proxy: bool,
        proxy: QtProxy,
    }

    /// What everything comes through: see `proxy.rs`.
    #[derive(Default)]
    struct QtProxy {
        is_socks: bool,
        host: String,
        port: u16,
        has_login: bool,
        username: String,
        password: String,
        /// What to tell the user when it wants a password, and when it refuses the one
        /// it got.
        wants_password: String,
        refused_password: String,
        /// What to ask it for before the page loads, to log in to it, or empty.
        login_url: String,
    }

    /// What to load, and how.
    struct QtPageRequest {
        url: String,
        enable_javascript: bool,
        /// Write the page's console messages to stderr.
        debug_javascript: bool,
        load_images: bool,
        print_backgrounds: bool,
        enable_plugins: bool,
        /// Zero leaves the engine's default.
        minimum_font_size: i32,
        /// Empty leaves the engine's default.
        default_encoding: String,
        /// The script that adds a style sheet to a page, or empty.
        style_script: String,
        /// The script that finds the parts of the page that do not load.  It writes each
        /// to the console after `TOKEN`, which is to be replaced.
        find_missing: String,
        /// Evaluated in order as soon as the page has loaded.
        run_scripts: Vec<String>,
        /// When not empty, wait until `window.status` is this string.
        window_status: String,
        /// Milliseconds to wait after all of the above.
        js_delay_ms: u32,
        /// Keep Chromium's process sandbox.  Only the first request of a
        /// process can turn it off, because the engine starts once.
        sandbox: bool,
        requests: QtRequests,
    }

    /// The picture to take, in CSS pixels.
    struct QtImageGeometry {
        width: i32,
        /// Zero takes the whole page, however tall it is.
        height: i32,
        /// Widen the picture when the page does not fit in `width`.
        smart_width: bool,
    }

    /// The paper to print on, in millimetres.  The margins are inside the page.
    struct QtPdfGeometry {
        page_width_mm: f64,
        page_height_mm: f64,
        margin_top_mm: f64,
        margin_right_mm: f64,
        margin_bottom_mm: f64,
        margin_left_mm: f64,
    }

    /// How to print: see `scale.rs`.
    struct QtPrintOptions {
        paper: QtPdfGeometry,
        /// The paper for pages that are wider than `wide_from` CSS pixels.
        /// Zero is no limit.
        wide_paper: QtPdfGeometry,
        wide_from: i32,
        /// The view to load the page in, in CSS pixels.
        view_width: i32,
        view_height: i32,
        /// How many pages to have open at the same time.
        open_pages: usize,
        /// Whether to print no more pages once one is not there.
        stop_at_error: bool,
    }

    /// A part of the page that may not have loaded.
    struct QtPart {
        url: String,
        /// Of HTTP, or 0 if it is not known.
        status: i32,
    }

    /// What came of the request for the page.
    #[derive(Default)]
    struct QtAnswer {
        /// There is nothing of the page, and so no document.
        is_missing: bool,
        /// Of HTTP if that is an error, such as 404, and otherwise 0.
        status: i32,
        /// Where the page is that is there.
        url: String,
        /// Why the page is missing, if there is more to say than the status.
        message: String,
        parts: Vec<QtPart>,
    }

    struct QtPicture {
        png: Vec<u8>,
        answer: QtAnswer,
    }

    struct QtPrintedPage {
        answer: QtAnswer,
        pdf: Vec<u8>,
        /// Whether it is on `wide_paper`.
        is_wide: bool,
        /// What `page_facts` returned.
        facts: String,
        /// The URLs of what may still apply its print styles.
        unread: Vec<String>,
    }

    unsafe extern "C++" {
        include!("wkhtmltopdf/webkit_renderer.h");

        fn render_png(
            request: &QtPageRequest,
            geometry: &QtImageGeometry,
            files: &FileGuard,
            requests: &Requests,
        ) -> Result<QtPicture>;

        /// Gives what came of each page, in their order.
        ///
        /// `screen_styles` is the script that makes the page print with its
        /// screen styles, or empty to print it with its print styles.
        /// `page_facts` is a script that is evaluated before the page prints.
        fn render_pdfs(
            pages: &QtPages,
            options: &QtPrintOptions,
            screen_styles: &str,
            page_facts: &str,
        ) -> Result<Vec<QtPrintedPage>>;
    }
}

pub use ffi::{
    render_pdfs, render_png, QtImageGeometry, QtPageRequest, QtPdfGeometry, QtPrintOptions,
    QtProxy, QtRequests,
};

/// A page to print.
pub struct QtPage {
    pub(crate) request: QtPageRequest,
    /// Which local files it may load.
    pub(crate) files: FileGuard,
    /// Who may get the cookies, the password and the headers.
    pub(crate) requests: Requests,
}

/// The pages to print.
pub struct QtPages(pub(crate) Vec<QtPage>);

impl QtPages {
    fn count(&self) -> usize {
        self.0.len()
    }

    fn request(&self, index: usize) -> &QtPageRequest {
        &self.0[index].request
    }

    fn files(&self, index: usize) -> &FileGuard {
        &self.0[index].files
    }

    fn requests(&self, index: usize) -> &Requests {
        &self.0[index].requests
    }
}

impl ffi::QtAnswer {
    /// What is wrong with the page that was asked for with this URL: an error if it is
    /// not there, and otherwise that it is the page of an error.
    pub(crate) fn check(&self, url: &str) -> Result<Option<LoadError>, RenderError> {
        let status = self.status.into();
        if !self.is_missing {
            return Ok(LoadError::of_answer(&self.url, status));
        }
        Err(RenderError::LoadFailed(LoadError {
            url: url.into(),
            status: LoadError::of_answer(url, status).and_then(|error| error.status),
            message: self.message.clone(),
            ..LoadError::default()
        }))
    }

    /// The parts of the page that did not load.
    pub(crate) fn missing_parts(&self, files: &FileGuard) -> Vec<LoadError> {
        let parts = self.parts.iter();
        let parts = parts.map(|part| LoadError::of_part(&part.url, part.status.into(), ""));
        files.missing(parts.collect())
    }
}

impl QtRequests {
    pub(crate) fn new(requests: &Requests, url: &str) -> Self {
        let pairs = |pairs: &[(String, String)]| {
            let pairs = pairs.iter().cloned();
            pairs
                .map(|(name, value)| ffi::QtPair { name, value })
                .collect()
        };
        let post = requests.post(url);
        let (username, password) = requests.login.clone().unwrap_or_default();
        Self {
            cookie_domains: requests.hosts.iter().map(Host::domain).collect(),
            cookies: pairs(&requests.cookies),
            cookie_header: requests.cookie_header().unwrap_or_default(),
            sends_cookie_header: requests.is_local && !requests.cookies.is_empty(),
            headers: pairs(&requests.headers),
            repeat_headers: requests.repeat_headers,
            has_login: requests.login.is_some(),
            username,
            password,
            is_post: post.is_some(),
            post_headers: post
                .as_ref()
                .map_or(Vec::new(), |(headers, _)| pairs(headers)),
            body: post.map_or(Vec::new(), |(_, body)| body),
            has_proxy: requests.proxy.is_some(),
            proxy: QtProxy {
                login_url: if requests.logs_in_to_proxy_first() {
                    LOGIN_URL.into()
                } else {
                    String::new()
                },
                ..requests
                    .proxy
                    .as_ref()
                    .map_or(QtProxy::default(), QtProxy::new)
            },
        }
    }
}

impl QtProxy {
    fn new(proxy: &ProxyServer) -> Self {
        let (username, password) = proxy.login.clone().unwrap_or_default();
        Self {
            is_socks: proxy.is_socks,
            host: proxy.host.clone(),
            port: proxy.port,
            has_login: proxy.login.is_some(),
            username,
            password,
            wants_password: proxy.login_failed(false),
            refused_password: proxy.login_failed(true),
            ..Self::default()
        }
    }
}
