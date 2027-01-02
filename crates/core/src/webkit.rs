//! WebKit rendering backend using native platform WebKit.
//!
//! - **macOS**: WKWebView (WebKit.framework + AppKit.framework)
//! - **Linux**: WebKitGTK (webkit2gtk + GTK 3)
//!
//! The native implementations live in `webkit_render_macos.m` and
//! `webkit_render_linux.c`; this module provides safe Rust wrappers
//! around the C FFI.
//!
//! When `has_webkit` is not set at build time (native libraries were not
//! found), every public function still exists but returns a descriptive
//! [`RenderError::BackendUnavailable`] error so that downstream crates
//! can compile unconditionally.

use std::collections::BTreeSet;
#[cfg(has_webkit)]
use std::collections::VecDeque;

use crate::appearance::Appearance;
use crate::file_access::FileAccess;
#[cfg(has_webkit)]
use crate::load_error::LoadError;
#[cfg(has_webkit)]
use crate::proxy::ProxyServer;
#[cfg(has_webkit)]
use crate::renderer::{
    page_facts_script, AfterLoad, Marks, PageFacts, OPEN_PAGES, SCREEN_STYLES_SCRIPT,
};
use crate::renderer::{
    the_only_page, HtmlInput, PageGeometry, PrintedPage, PrintedPages, RenderError, RenderedPage,
    Renderer,
};
use crate::requests::PageRequests;
#[cfg(has_webkit)]
use crate::requests::{Host, Requests};
#[cfg(has_webkit)]
use crate::scale::EngineScale;
use crate::scale::PrintScale;

// ---------------------------------------------------------------------------
// FFI declarations — only compiled when native WebKit is available
// ---------------------------------------------------------------------------

#[cfg(has_webkit)]
mod ffi {
    use std::os::raw::{c_char, c_int, c_uchar, c_void};

    #[repr(C)]
    pub(super) struct WkPaper {
        pub width_mm: f64,
        pub height_mm: f64,
        pub margin_top_mm: f64,
        pub margin_bottom_mm: f64,
        pub margin_left_mm: f64,
        pub margin_right_mm: f64,
        pub css: *const c_char,
    }

    #[repr(C)]
    pub(super) struct WkScripts {
        pub enable_javascript: c_int,
        pub run_scripts: *const *const c_char,
        pub window_status: *const c_char,
        pub js_delay_ms: c_int,
        pub find_missing: *const c_char,
        pub loading_property: *const c_char,
    }

    #[repr(C)]
    pub(super) struct WkAppearance {
        pub print_backgrounds: c_int,
        pub load_images: c_int,
        pub minimum_font_size: c_int,
        pub default_encoding: *const c_char,
        pub style_sheet: *const c_char,
        pub style_script: *const c_char,
    }

    #[repr(C)]
    pub(super) struct WkPdfOptions {
        pub paper: WkPaper,
        pub wide_paper: WkPaper,
        pub wide_from: c_int,
        pub view_width: c_int,
        pub view_height: c_int,
        pub appearance: WkAppearance,
        pub scripts: WkScripts,
        pub print_media_type: c_int,
        pub screen_styles: *const c_char,
        pub content_rules: *const c_char,
        pub page_facts: *const c_char,
        pub requests: WkRequests,
    }

    #[repr(C)]
    pub(super) struct WkRequests {
        pub hosts: *const *const c_char,
        pub cookies: *const *const c_char,
        pub headers: *const *const c_char,
        pub username: *const c_char,
        pub password: *const c_char,
        pub body: *const c_uchar,
        pub body_len: usize,
        pub form_script: *const c_char,
        pub proxy: WkProxy,
    }

    #[repr(C)]
    pub(super) struct WkProxy {
        pub url: *const c_char,
        pub host: *const c_char,
        pub port: c_int,
        pub is_socks: c_int,
        pub username: *const c_char,
        pub password: *const c_char,
        pub bypass: *const *const c_char,
        pub wants_password: *const c_char,
        pub refused_password: *const c_char,
    }

    #[repr(C)]
    pub(super) struct WkAnswer {
        pub status: c_int,
        pub url: *mut c_char,
        pub missing_parts: *mut c_char,
        pub timed_out: c_int,
    }

    /// A page that the C side has open.
    #[repr(C)]
    pub(super) struct WkPdfPage {
        _private: [u8; 0],
    }

    extern "C" {
        pub fn wk_open_pdf(
            url: *const c_char,
            opts: *const WkPdfOptions,
            beside: *const WkPdfPage,
            out_page: *mut *mut WkPdfPage,
        ) -> c_int;

        pub fn wk_print_pdf(
            page: *mut WkPdfPage,
            out_data: *mut *mut c_uchar,
            out_len: *mut usize,
            out_is_wide: *mut c_int,
            out_facts: *mut *mut c_char,
            out_unread: *mut *mut c_char,
            out_script_errors: *mut *mut c_char,
            out_answer: *mut WkAnswer,
        ) -> c_int;

        pub fn wk_close_pdf(page: *mut WkPdfPage);

        pub fn wk_render_png(
            url: *const c_char,
            viewport_width: c_int,
            viewport_height: c_int,
            smart_width: c_int,
            scripts: *const WkScripts,
            content_rules: *const c_char,
            requests: *const WkRequests,
            appearance: *const WkAppearance,
            out_data: *mut *mut c_uchar,
            out_len: *mut usize,
            out_script_errors: *mut *mut c_char,
            out_answer: *mut WkAnswer,
        ) -> c_int;

        pub fn wk_last_error() -> *const c_char;

        pub fn wk_free(ptr: *mut c_void);
    }
}

/// Read the thread-local error message from the C side.
#[cfg(has_webkit)]
fn last_error() -> String {
    unsafe {
        let ptr = ffi::wk_last_error();
        if ptr.is_null() {
            return "unknown error".into();
        }
        std::ffi::CStr::from_ptr(ptr).to_string_lossy().into_owned()
    }
}

/// Take over a string of the C side, which may be null.
#[cfg(has_webkit)]
fn take_string(text: *mut std::os::raw::c_char) -> Option<String> {
    if text.is_null() {
        return None;
    }
    unsafe {
        let copy = std::ffi::CStr::from_ptr(text)
            .to_string_lossy()
            .into_owned();
        ffi::wk_free(text.cast());
        Some(copy)
    }
}

/// Message returned when WebKit was not found at build time.
#[cfg(not(has_webkit))]
const NOT_AVAILABLE: &str =
    "WebKit backend is not available: the native WebKit libraries were not \
     found at build time. Install webkit2gtk-4.1-dev (Linux) or use macOS, \
     then rebuild.";

/// The rules that block the files a page may not use, if there are any.
#[cfg(has_webkit)]
fn content_rules(
    files: &FileAccess,
    page: &HtmlInput,
) -> Result<Option<std::ffi::CString>, RenderError> {
    let rules = files.content_rules(page).map(std::ffi::CString::new);
    rules
        .transpose()
        .map_err(|e| RenderError::RenderFailed(e.to_string()))
}

/// [`AfterLoad`] as the C side takes it, and the strings it points to.
#[cfg(has_webkit)]
struct CScripts {
    enable_javascript: bool,
    run_scripts: CStrings,
    window_status: Option<std::ffi::CString>,
    js_delay_ms: std::os::raw::c_int,
    find_missing: Option<std::ffi::CString>,
    loading_property: std::ffi::CString,
}

#[cfg(has_webkit)]
impl CScripts {
    fn new(enable_javascript: bool, then: &AfterLoad) -> Result<Self, RenderError> {
        Ok(Self {
            enable_javascript,
            run_scripts: CStrings::new(then.run_scripts.iter().map(String::as_str))?,
            window_status: then.window_status.map(c_string).transpose()?,
            js_delay_ms: then.js_delay.as_millis().try_into().unwrap_or(i32::MAX),
            #[cfg(target_os = "macos")]
            find_missing: Some(c_string(&crate::load_error::missing_parts_script(
                "text => webkit.messageHandlers.wkhtmltopdf.postMessage(text)",
            ))?),
            #[cfg(not(target_os = "macos"))]
            find_missing: None,
            loading_property: c_string(include_str!("loading_property.js"))?,
        })
    }

    /// Valid for as long as `self`.
    fn to_ffi(&self) -> ffi::WkScripts {
        ffi::WkScripts {
            enable_javascript: self.enable_javascript.into(),
            run_scripts: self.run_scripts.pointers.as_ptr(),
            window_status: pointer_or_null(&self.window_status),
            js_delay_ms: self.js_delay_ms,
            find_missing: pointer_or_null(&self.find_missing),
            loading_property: self.loading_property.as_ptr(),
        }
    }
}

/// Strings as the C side takes them, in a list that ends with null.
#[cfg(has_webkit)]
struct CStrings {
    _strings: Vec<std::ffi::CString>,
    pointers: Vec<*const std::os::raw::c_char>,
}

#[cfg(has_webkit)]
impl CStrings {
    fn new<'a>(strings: impl IntoIterator<Item = &'a str>) -> Result<Self, RenderError> {
        let strings = strings.into_iter().map(c_string);
        let strings = strings.collect::<Result<Vec<_>, _>>()?;
        let pointers = strings.iter().map(|string| string.as_ptr());
        Ok(Self {
            pointers: pointers.chain([std::ptr::null()]).collect(),
            _strings: strings,
        })
    }

    /// Names and values, one after the other.
    fn of_pairs(pairs: &[(String, String)]) -> Result<Self, RenderError> {
        let pairs = pairs.iter();
        Self::new(pairs.flat_map(|(name, value)| [name.as_str(), value.as_str()]))
    }
}

#[cfg(has_webkit)]
fn c_string(text: &str) -> Result<std::ffi::CString, RenderError> {
    std::ffi::CString::new(text)
        .map_err(|_| RenderError::RenderFailed("a NUL byte in an option".into()))
}

/// [`Requests`] as the C side takes them, and what they point to.
#[cfg(has_webkit)]
struct CRequests {
    hosts: CStrings,
    cookies: CStrings,
    headers: CStrings,
    username: Option<std::ffi::CString>,
    password: Option<std::ffi::CString>,
    body: Option<Vec<u8>>,
    form_script: Option<std::ffi::CString>,
    proxy: CProxy,
}

#[cfg(has_webkit)]
impl CRequests {
    fn new(requests: &Requests, url: &str) -> Result<Self, RenderError> {
        let hosts: Vec<String> = requests.hosts.iter().map(Host::domain).collect();
        let (username, password) = requests.login.clone().unzip();
        #[cfg(target_os = "linux")]
        if requests.posts() && !requests.headers.is_empty() {
            return Err(RenderError::RenderFailed(
                "on Linux, webkit cannot do both --custom-header and --post; chrome can".into(),
            ));
        }
        // WebKitGTK cannot be given a body.
        #[cfg(target_os = "linux")]
        let (headers, body, form_script) =
            (requests.headers.clone(), None, requests.form_script(url));
        #[cfg(not(target_os = "linux"))]
        let (headers, body, form_script) = match requests.post(url) {
            Some((headers, body)) => (headers, Some(body), None::<String>),
            None => (requests.headers.clone(), None, None),
        };
        let optional = |text: Option<String>| text.as_deref().map(c_string).transpose();
        Ok(Self {
            hosts: CStrings::new(hosts.iter().map(String::as_str))?,
            cookies: CStrings::of_pairs(&requests.cookies)?,
            headers: CStrings::of_pairs(&headers)?,
            username: optional(username)?,
            password: optional(password)?,
            body,
            form_script: optional(form_script)?,
            proxy: CProxy::new(requests.proxy.as_ref())?,
        })
    }

    /// Valid for as long as `self`.
    fn to_ffi(&self) -> ffi::WkRequests {
        ffi::WkRequests {
            hosts: self.hosts.pointers.as_ptr(),
            cookies: self.cookies.pointers.as_ptr(),
            headers: self.headers.pointers.as_ptr(),
            username: pointer_or_null(&self.username),
            password: pointer_or_null(&self.password),
            body: self
                .body
                .as_ref()
                .map_or(std::ptr::null(), |body| body.as_ptr()),
            body_len: self.body.as_ref().map_or(0, Vec::len),
            form_script: pointer_or_null(&self.form_script),
            proxy: self.proxy.to_ffi(),
        }
    }
}

/// A [`ProxyServer`] as the C side takes it, and the strings it points to.
#[cfg(has_webkit)]
struct CProxy {
    url: Option<std::ffi::CString>,
    host: Option<std::ffi::CString>,
    port: u16,
    is_socks: bool,
    username: Option<std::ffi::CString>,
    password: Option<std::ffi::CString>,
    bypass: CStrings,
    wants_password: Option<std::ffi::CString>,
    refused_password: Option<std::ffi::CString>,
}

#[cfg(has_webkit)]
impl CProxy {
    fn new(proxy: Option<&ProxyServer>) -> Result<Self, RenderError> {
        let optional = |text: Option<String>| text.as_deref().map(c_string).transpose();
        let (username, password) = proxy.and_then(|proxy| proxy.login.clone()).unzip();
        let bypass = proxy.map_or(Vec::new(), ProxyServer::bypassed_hosts);
        Ok(Self {
            url: optional(proxy.map(ProxyServer::url))?,
            host: optional(proxy.map(|proxy| proxy.host.clone()))?,
            port: proxy.map_or(0, |proxy| proxy.port),
            is_socks: proxy.is_some_and(|proxy| proxy.is_socks),
            username: optional(username)?,
            password: optional(password)?,
            bypass: CStrings::new(bypass.iter().map(String::as_str))?,
            wants_password: optional(proxy.map(|proxy| proxy.login_failed(false)))?,
            refused_password: optional(proxy.map(|proxy| proxy.login_failed(true)))?,
        })
    }

    /// Valid for as long as `self`.
    fn to_ffi(&self) -> ffi::WkProxy {
        ffi::WkProxy {
            url: pointer_or_null(&self.url),
            host: pointer_or_null(&self.host),
            port: self.port.into(),
            is_socks: self.is_socks.into(),
            username: pointer_or_null(&self.username),
            password: pointer_or_null(&self.password),
            bypass: self.bypass.pointers.as_ptr(),
            wants_password: pointer_or_null(&self.wants_password),
            refused_password: pointer_or_null(&self.refused_password),
        }
    }
}

/// [`Appearance`] as the C side takes it, and the strings it points to.
#[cfg(has_webkit)]
struct CAppearance {
    print_backgrounds: bool,
    load_images: bool,
    minimum_font_size: i32,
    default_encoding: Option<std::ffi::CString>,
    style_sheet: Option<std::ffi::CString>,
    style_script: Option<std::ffi::CString>,
}

#[cfg(has_webkit)]
impl CAppearance {
    fn new(appearance: &Appearance, style_sheet: Option<String>) -> Result<Self, RenderError> {
        // Browsers read it as this character.
        let style_sheet = style_sheet.map(|css| css.replace('\0', "\u{fffd}"));
        let script = style_sheet.as_deref().map(Appearance::style_script);
        Ok(Self {
            print_backgrounds: appearance.print_backgrounds,
            load_images: appearance.load_images,
            minimum_font_size: appearance.minimum_font_size.unwrap_or(0),
            default_encoding: appearance.default_encoding.map(c_string).transpose()?,
            style_script: script.as_deref().map(c_string).transpose()?,
            style_sheet: style_sheet.as_deref().map(c_string).transpose()?,
        })
    }

    /// Valid for as long as `self`.
    fn to_ffi(&self) -> ffi::WkAppearance {
        ffi::WkAppearance {
            print_backgrounds: self.print_backgrounds.into(),
            load_images: self.load_images.into(),
            minimum_font_size: self.minimum_font_size,
            default_encoding: pointer_or_null(&self.default_encoding),
            style_sheet: pointer_or_null(&self.style_sheet),
            style_script: pointer_or_null(&self.style_script),
        }
    }
}

/// The warnings for the scripts that failed, one in each line of a string of the C
/// side, which may be null.
#[cfg(has_webkit)]
fn script_warnings(errors: *mut std::os::raw::c_char) -> Vec<String> {
    let errors = take_string(errors).unwrap_or_default();
    errors.lines().map(AfterLoad::warning).collect()
}

/// What is wrong with a page, from what the C side returned and the server answered:
/// an error for one that is not there, and otherwise that it is the page of an error.
#[cfg(has_webkit)]
fn check(
    rc: i32,
    url: &str,
    answer: &ffi::WkAnswer,
    requests: &PageRequests,
) -> Result<Option<LoadError>, RenderError> {
    // In a program built with the SDK of macOS 14 or older, WebKit does not say that the
    // proxy refuses the password.  Now and then it only waits, and on macOS 26 always.
    #[cfg(target_os = "macos")]
    if let (true, Some(proxy)) = (answer.timed_out != 0, &requests.proxy) {
        if proxy.refuses_login(url) {
            return Err(RenderError::LoadFailed(LoadError {
                url: url.into(),
                status: Some(407),
                message: proxy.login_failed(proxy.login.is_some()),
                ..LoadError::default()
            }));
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = requests;

    let answered = take_string(answer.url).unwrap_or_else(|| url.into());
    let error = LoadError::of_answer(&answered, answer.status.into());
    Err(match rc {
        0 => return Ok(error),
        -1 => RenderError::BackendUnavailable(last_error()),
        -2 => RenderError::LoadFailed(LoadError {
            url: url.into(),
            status: error.and_then(|error| error.status),
            message: last_error(),
            ..LoadError::default()
        }),
        -3 => RenderError::RenderFailed(last_error()),
        _ => RenderError::Io(std::io::Error::other(last_error())),
    })
}

/// The parts of the page that did not load, from what the C side says.
#[cfg(has_webkit)]
fn missing_parts(answer: &ffi::WkAnswer) -> Vec<LoadError> {
    let lines = take_string(answer.missing_parts).unwrap_or_default();
    let part = |line: &str| {
        let mut fields = line.splitn(3, '\t');
        let status = fields.next()?.parse().ok()?;
        let url = fields.next()?;
        Some(LoadError::of_part(
            url,
            status,
            fields.next().unwrap_or_default(),
        ))
    };
    lines.lines().filter_map(part).collect()
}

/// To be filled in by the C side.
#[cfg(has_webkit)]
const NO_ANSWER: ffi::WkAnswer = ffi::WkAnswer {
    status: 0,
    url: std::ptr::null_mut(),
    missing_parts: std::ptr::null_mut(),
    timed_out: 0,
};

#[cfg(has_webkit)]
fn pointer_or_null(text: &Option<std::ffi::CString>) -> *const std::os::raw::c_char {
    text.as_ref().map_or(std::ptr::null(), |text| text.as_ptr())
}

// ---------------------------------------------------------------------------
// WebkitPdfOptions — Rust mirror of WkPdfOptions for public API
// ---------------------------------------------------------------------------

/// Options for WebKit PDF rendering.
pub struct WebkitPdfOptions {
    /// The paper and its margins.
    pub geometry: PageGeometry,
    /// How large the page is on it.
    pub scale: PrintScale,
    /// How the page looks.
    pub appearance: Appearance,
    pub enable_javascript: bool,
    /// Scripts to run in the page once it has loaded.
    pub run_scripts: Vec<String>,
    /// Wait until `window.status` is this string.
    pub window_status: Option<String>,
    /// Milliseconds to wait after the page has loaded and all that.
    pub js_delay_ms: u32,
    /// Use the page's print styles instead of its screen styles.
    pub print_media_type: bool,
    /// Find the headings: see [`crate::renderer::PageFacts::headings`].
    pub find_headings: bool,
    /// Find what has these names: see [`crate::renderer::PageFacts::names`].
    pub find_names: BTreeSet<String>,
    /// The local files that the page may use.
    pub files: FileAccess,
    /// What goes along with its requests.
    pub requests: PageRequests,
}

impl Default for WebkitPdfOptions {
    fn default() -> Self {
        Self {
            geometry: PageGeometry::default(),
            scale: PrintScale::default(),
            appearance: Appearance::default(),
            enable_javascript: true,
            run_scripts: Vec::new(),
            window_status: None,
            js_delay_ms: 200,
            print_media_type: false,
            find_headings: false,
            find_names: BTreeSet::new(),
            files: FileAccess::default(),
            requests: PageRequests::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// webkit_print_to_pdf — high-level PDF rendering function
// ---------------------------------------------------------------------------

/// Print an HTML page to PDF via the native WebKit engine.
pub fn webkit_print_to_pdf(
    input: &HtmlInput,
    opts: &WebkitPdfOptions,
) -> Result<PrintedPage, RenderError> {
    the_only_page(webkit_print_all_to_pdf(
        std::slice::from_ref(input),
        opts,
        true,
    )?)
}

/// Print several pages, each to a PDF of its own: see [`PrintedPages`].
///
/// On Linux they share the processes of the engine, and with them what servers store
/// there, such as cookies.
#[cfg(has_webkit)]
pub fn webkit_print_all_to_pdf(
    inputs: &[HtmlInput],
    opts: &WebkitPdfOptions,
    stop_at_error: bool,
) -> Result<PrintedPages, RenderError> {
    let mut printed = PrintedPages::new();
    let mut open = VecDeque::new();
    let mut inputs = inputs.iter();
    loop {
        // The next ones load while the first one is printed.
        while open.len() < OPEN_PAGES {
            let Some(input) = inputs.next() else { break };
            let beside = open.back();
            let beside = beside.and_then(|page: &Result<WebkitPage, _>| page.as_ref().ok());
            let page = WebkitPage::open(input, opts, beside);
            open.push_back(page);
        }
        let Some(page) = open.pop_front() else {
            return Ok(printed);
        };
        let page = match page.and_then(WebkitPage::print) {
            Ok(page) => Ok(page),
            Err(RenderError::LoadFailed(error)) => Err(error),
            Err(error) => return Err(error),
        };
        let has_failed = page.is_err();
        printed.push(page);
        if has_failed && stop_at_error {
            return Ok(printed);
        }
    }
}

/// A page that loads in order to be printed.
#[cfg(has_webkit)]
struct WebkitPage<'a> {
    page: *mut ffi::WkPdfPage,
    input: &'a HtmlInput,
    opts: &'a WebkitPdfOptions,
    /// What `page` points to.
    c_opts: CPdfOptions,
}

#[cfg(has_webkit)]
impl<'a> WebkitPage<'a> {
    /// `beside` is another one with the same options, if there is one.
    fn open(
        input: &'a HtmlInput,
        opts: &'a WebkitPdfOptions,
        beside: Option<&Self>,
    ) -> Result<Self, RenderError> {
        let c_opts = CPdfOptions::new(input, opts)?;
        let mut page = std::ptr::null_mut();
        // SAFETY: what both point to lives in `c_opts`, which does not move on the heap
        // and ends after the page does.  `beside` is open.
        let rc = unsafe {
            ffi::wk_open_pdf(
                c_opts.url.as_ptr(),
                &c_opts.to_ffi(),
                beside.map_or(std::ptr::null(), |beside| beside.page.cast_const()),
                &mut page,
            )
        };
        let url = input.to_url_string();
        check(rc, &url, &NO_ANSWER, &opts.requests)?;
        Ok(Self {
            page,
            input,
            opts,
            c_opts,
        })
    }

    /// Wait for the page, and print it.
    fn print(self) -> Result<PrintedPage, RenderError> {
        use std::ptr;

        let (input, opts) = (self.input, self.opts);
        let mut data: *mut u8 = ptr::null_mut();
        let mut len: usize = 0;
        let mut is_wide = 0;
        let mut facts = ptr::null_mut();
        let mut unread = ptr::null_mut();
        let mut script_errors = ptr::null_mut();
        let mut answer = NO_ANSWER;

        // SAFETY: the page is open, and the others are variables of this function.
        let rc = unsafe {
            ffi::wk_print_pdf(
                self.page,
                &mut data,
                &mut len,
                &mut is_wide,
                &mut facts,
                &mut unread,
                &mut script_errors,
                &mut answer,
            )
        };
        let mut warnings = script_warnings(script_errors);
        warnings.extend_from_slice(&self.c_opts.warnings);

        let load_error = check(rc, &input.to_url_string(), &answer, &opts.requests)?;
        let guard = opts.files.guard(input);
        let missing_parts = guard.missing(missing_parts(&answer));
        warnings.extend(guard.warnings());

        if data.is_null() || len == 0 {
            return Err(RenderError::RenderFailed(
                "WebKit produced empty output".into(),
            ));
        }

        // SAFETY: the C side says that there is as much, and that it is ours now.
        let bytes = unsafe { std::slice::from_raw_parts(data, len).to_vec() };
        unsafe { ffi::wk_free(data.cast()) };

        let scale = self.c_opts.scales[usize::from(is_wide != 0)];
        let facts = take_string(facts);
        let facts = facts.and_then(|facts| PageFacts::read(&facts, &opts.scale, &opts.geometry));
        let unread = take_string(unread).unwrap_or_default();
        Ok(PrintedPage::new(bytes, scale, facts, unread.lines())
            .with_warnings(warnings)
            .with_load_error(load_error)
            .with_missing_parts(missing_parts))
    }
}

#[cfg(has_webkit)]
impl Drop for WebkitPage<'_> {
    fn drop(&mut self) {
        // SAFETY: it is open, and nobody uses it after this.
        unsafe { ffi::wk_close_pdf(self.page) };
    }
}

/// [`WebkitPdfOptions`] for a page as the C side takes them, and what they point to.
#[cfg(has_webkit)]
struct CPdfOptions {
    url: std::ffi::CString,
    /// The one for most pages, and the one for wide pages.
    papers: [PageGeometry; 2],
    scales: [f64; 2],
    css: [std::ffi::CString; 2],
    wide_from: i32,
    view: (i32, i32),
    appearance: CAppearance,
    scripts: CScripts,
    print_media_type: bool,
    screen_styles: std::ffi::CString,
    content_rules: Option<std::ffi::CString>,
    page_facts: std::ffi::CString,
    requests: CRequests,
    /// What cannot be done as asked, for the user.
    warnings: Vec<String>,
}

#[cfg(has_webkit)]
impl CPdfOptions {
    fn new(input: &HtmlInput, opts: &WebkitPdfOptions) -> Result<Self, RenderError> {
        let url = input.to_url_string();
        let scale = opts.scale.paper(&opts.geometry, EngineScale::WEBKIT);
        // Without a limit for wide pages both papers are the same.
        let (wide_from, wide_scale) = scale.wide.unwrap_or((0.0, scale.normal));
        let scales = [scale.normal, wide_scale];
        let papers = scales.map(|scale| opts.geometry.before_scaling(scale));

        let page_facts = page_facts_script(
            Marks::Areas,
            opts.appearance.print_backgrounds,
            opts.find_headings,
            &opts.find_names,
        );
        // The answer is that of the last script.
        #[cfg(target_os = "macos")]
        let page_facts = crate::renderer::gradient_alphas_script() + &page_facts;

        let then = AfterLoad::new(
            opts.enable_javascript,
            &opts.run_scripts,
            &opts.window_status,
            opts.js_delay_ms,
        );
        let requests = opts.requests.for_page(input)?;
        #[cfg(target_os = "linux")]
        let style_sheet = opts.appearance.style_sheet_to_print(opts.print_media_type);
        #[cfg(not(target_os = "linux"))]
        let style_sheet = opts.appearance.style_sheet();
        Ok(Self {
            // Otherwise the page's own @page rules win over the options.
            css: [c_string(&papers[0].css())?, c_string(&papers[1].css())?],
            papers,
            scales,
            wide_from: wide_from.ceil() as i32,
            view: opts.scale.view(&opts.geometry),
            appearance: CAppearance::new(&opts.appearance, style_sheet)?,
            scripts: CScripts::new(opts.enable_javascript, &then)?,
            print_media_type: opts.print_media_type,
            screen_styles: c_string(SCREEN_STYLES_SCRIPT)?,
            content_rules: content_rules(&opts.files, input)?,
            page_facts: c_string(&page_facts)?,
            // macOS 26 and WebKitGTK 2.52 send cookies for what a local page loads,
            // macOS 27 and WebKitGTK 2.54 do not, and there is no setting for it.
            warnings: requests.warnings(false),
            requests: CRequests::new(&requests, &url)?,
            url: c_string(&url)?,
        })
    }

    /// Valid for as long as `self`.
    fn to_ffi(&self) -> ffi::WkPdfOptions {
        let paper = |index: usize| {
            let paper = &self.papers[index];
            ffi::WkPaper {
                width_mm: paper.page_width_mm,
                height_mm: paper.page_height_mm,
                margin_top_mm: paper.margin_top_mm,
                margin_bottom_mm: paper.margin_bottom_mm,
                margin_left_mm: paper.margin_left_mm,
                margin_right_mm: paper.margin_right_mm,
                css: self.css[index].as_ptr(),
            }
        };
        ffi::WkPdfOptions {
            paper: paper(0),
            wide_paper: paper(1),
            wide_from: self.wide_from,
            view_width: self.view.0,
            view_height: self.view.1,
            appearance: self.appearance.to_ffi(),
            scripts: self.scripts.to_ffi(),
            print_media_type: self.print_media_type.into(),
            screen_styles: self.screen_styles.as_ptr(),
            content_rules: pointer_or_null(&self.content_rules),
            page_facts: self.page_facts.as_ptr(),
            requests: self.requests.to_ffi(),
        }
    }
}

/// Stub when native WebKit was not found at build time.
#[cfg(not(has_webkit))]
pub fn webkit_print_all_to_pdf(
    _inputs: &[HtmlInput],
    _opts: &WebkitPdfOptions,
    _stop_at_error: bool,
) -> Result<PrintedPages, RenderError> {
    Err(RenderError::BackendUnavailable(NOT_AVAILABLE.into()))
}

// ---------------------------------------------------------------------------
// WebkitRenderer — Renderer trait implementation (screenshots → PNG)
// ---------------------------------------------------------------------------

/// A [`Renderer`] that takes PNG pictures with the native WebKit engine.
pub struct WebkitRenderer {
    /// Width of a picture in CSS pixels.
    pub viewport_width: i32,
    /// Height of a picture in CSS pixels; 0 takes the whole page.
    pub viewport_height: i32,
    /// Widen a picture when the page does not fit in `viewport_width`.
    pub smart_width: bool,
    /// Whether the page may run JavaScript.
    pub enable_javascript: bool,
    /// Scripts to run in the page once it has loaded.
    pub run_scripts: Vec<String>,
    /// Wait until `window.status` is this string.
    pub window_status: Option<String>,
    /// Milliseconds to wait after the page has loaded and all that.
    pub js_delay: u32,
    /// The local files that the page may use.
    pub files: FileAccess,
    /// What goes along with its requests.
    pub requests: PageRequests,
    /// How the page looks.
    pub appearance: Appearance,
}

impl WebkitRenderer {
    pub fn new() -> Self {
        Self {
            viewport_width: 1024,
            viewport_height: 0,
            smart_width: true,
            enable_javascript: true,
            run_scripts: Vec::new(),
            window_status: None,
            js_delay: 200,
            files: FileAccess::default(),
            requests: PageRequests::default(),
            appearance: Appearance::default(),
        }
    }
}

impl Default for WebkitRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl Renderer for WebkitRenderer {
    #[cfg(has_webkit)]
    fn render(&self, input: &HtmlInput) -> Result<RenderedPage, RenderError> {
        use std::ffi::CString;
        use std::os::raw::c_int;
        use std::ptr;

        let url_str = input.to_url_string();
        let c_url = CString::new(url_str.as_str()).map_err(|e| {
            RenderError::RenderFailed(format!("URL contains interior NUL byte: {e}"))
        })?;

        let content_rules = content_rules(&self.files, input)?;
        let then = AfterLoad::new(
            self.enable_javascript,
            &self.run_scripts,
            &self.window_status,
            self.js_delay,
        );
        let scripts = CScripts::new(self.enable_javascript, &then)?;
        let requests = self.requests.for_page(input)?;
        // macOS 26 and WebKitGTK 2.52 send cookies for what a local page loads, macOS 27
        // and WebKitGTK 2.54 do not, and there is no setting for it.
        let request_warnings = requests.warnings(false);
        let requests = CRequests::new(&requests, &url_str)?;
        let appearance = CAppearance::new(&self.appearance, self.appearance.style_sheet())?;
        let mut script_errors = ptr::null_mut();
        let mut answer = NO_ANSWER;

        let mut data: *mut u8 = ptr::null_mut();
        let mut len: usize = 0;

        let rc = unsafe {
            ffi::wk_render_png(
                c_url.as_ptr(),
                self.viewport_width as c_int,
                self.viewport_height as c_int,
                self.smart_width as c_int,
                &scripts.to_ffi(),
                pointer_or_null(&content_rules),
                &requests.to_ffi(),
                &appearance.to_ffi(),
                &mut data,
                &mut len,
                &mut script_errors,
                &mut answer,
            )
        };
        let mut warnings = script_warnings(script_errors);
        warnings.extend(request_warnings);

        let load_error = check(rc, &url_str, &answer, &self.requests)?;
        let guard = self.files.guard(input);
        let missing_parts = guard.missing(missing_parts(&answer));
        warnings.extend(guard.warnings());

        if data.is_null() || len == 0 {
            return Err(RenderError::RenderFailed(
                "WebKit produced empty screenshot".into(),
            ));
        }

        let bytes = unsafe { std::slice::from_raw_parts(data, len).to_vec() };
        unsafe { ffi::wk_free(data.cast()) };

        Ok(RenderedPage {
            bytes,
            mime_type: "image/png".into(),
            warnings,
            load_error,
            missing_parts,
        })
    }

    #[cfg(not(has_webkit))]
    fn render(&self, _input: &HtmlInput) -> Result<RenderedPage, RenderError> {
        Err(RenderError::BackendUnavailable(NOT_AVAILABLE.into()))
    }
}
