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

use crate::file_access::FileAccess;
#[cfg(has_webkit)]
use crate::renderer::{page_facts_script, Marks, PageFacts, SCREEN_STYLES_SCRIPT};
use crate::renderer::{HtmlInput, PageGeometry, PrintedPage, RenderError, RenderedPage, Renderer};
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
    pub(super) struct WkPdfOptions {
        pub paper: WkPaper,
        pub wide_paper: WkPaper,
        pub wide_from: c_int,
        pub view_width: c_int,
        pub view_height: c_int,
        pub print_backgrounds: c_int,
        pub js_delay_ms: c_int,
        pub enable_javascript: c_int,
        pub print_media_type: c_int,
        pub screen_styles: *const c_char,
        pub content_rules: *const c_char,
        pub page_facts: *const c_char,
    }

    extern "C" {
        pub fn wk_render_pdf(
            url: *const c_char,
            opts: *const WkPdfOptions,
            out_data: *mut *mut c_uchar,
            out_len: *mut usize,
            out_is_wide: *mut c_int,
            out_facts: *mut *mut c_char,
            out_unread: *mut *mut c_char,
        ) -> c_int;

        pub fn wk_render_png(
            url: *const c_char,
            viewport_width: c_int,
            viewport_height: c_int,
            smart_width: c_int,
            js_delay_ms: c_int,
            enable_javascript: c_int,
            content_rules: *const c_char,
            out_data: *mut *mut c_uchar,
            out_len: *mut usize,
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
    pub print_backgrounds: bool,
    pub js_delay_ms: u32,
    pub enable_javascript: bool,
    /// Use the page's print styles instead of its screen styles.
    pub print_media_type: bool,
    /// Find the headings: see [`crate::renderer::PageFacts::headings`].
    pub find_headings: bool,
    /// Find what has these names: see [`crate::renderer::PageFacts::names`].
    pub find_names: BTreeSet<String>,
    /// The local files that the page may use.
    pub files: FileAccess,
}

impl Default for WebkitPdfOptions {
    fn default() -> Self {
        Self {
            geometry: PageGeometry::default(),
            scale: PrintScale::default(),
            print_backgrounds: true,
            js_delay_ms: 200,
            enable_javascript: true,
            print_media_type: false,
            find_headings: false,
            find_names: BTreeSet::new(),
            files: FileAccess::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// webkit_print_to_pdf — high-level PDF rendering function
// ---------------------------------------------------------------------------

/// Print an HTML page to PDF via the native WebKit engine.
#[cfg(has_webkit)]
pub fn webkit_print_to_pdf(
    input: &HtmlInput,
    opts: &WebkitPdfOptions,
) -> Result<PrintedPage, RenderError> {
    use std::ffi::{CStr, CString};
    use std::os::raw::c_int;
    use std::ptr;

    let url_str = input.to_url_string();
    let c_url = CString::new(url_str.as_str())
        .map_err(|e| RenderError::RenderFailed(format!("URL contains interior NUL byte: {e}")))?;

    let scale = opts.scale.paper(&opts.geometry, EngineScale::WEBKIT);
    // Without a limit for wide pages both papers are the same.
    let (wide_from, wide_scale) = scale.wide.unwrap_or((0.0, scale.normal));
    let papers = [scale.normal, wide_scale].map(|scale| opts.geometry.before_scaling(scale));
    // Otherwise the page's own @page rules win over the options.
    let css = [CString::new(papers[0].css()), CString::new(papers[1].css())];
    let [Ok(css), Ok(wide_css)] = &css else {
        return Err(RenderError::RenderFailed("a NUL byte in a number".into()));
    };
    let ffi_paper = |paper: &PageGeometry, css: &CStr| ffi::WkPaper {
        width_mm: paper.page_width_mm,
        height_mm: paper.page_height_mm,
        margin_top_mm: paper.margin_top_mm,
        margin_bottom_mm: paper.margin_bottom_mm,
        margin_left_mm: paper.margin_left_mm,
        margin_right_mm: paper.margin_right_mm,
        css: css.as_ptr(),
    };
    let (view_width, view_height) = opts.scale.view(&opts.geometry);
    let screen_styles =
        CString::new(SCREEN_STYLES_SCRIPT).map_err(|e| RenderError::RenderFailed(e.to_string()))?;

    let page_facts = page_facts_script(Marks::Areas, opts.find_headings, &opts.find_names);
    // The answer is that of the last script.
    #[cfg(target_os = "macos")]
    let page_facts = crate::renderer::gradient_alphas_script() + &page_facts;
    let page_facts =
        CString::new(page_facts).map_err(|e| RenderError::RenderFailed(e.to_string()))?;

    let content_rules = content_rules(&opts.files, input)?;

    let c_opts = ffi::WkPdfOptions {
        paper: ffi_paper(&papers[0], css),
        wide_paper: ffi_paper(&papers[1], wide_css),
        wide_from: wide_from.ceil() as c_int,
        view_width,
        view_height,
        print_backgrounds: opts.print_backgrounds as c_int,
        js_delay_ms: opts.js_delay_ms as c_int,
        enable_javascript: opts.enable_javascript as c_int,
        print_media_type: opts.print_media_type as c_int,
        screen_styles: screen_styles.as_ptr(),
        content_rules: pointer_or_null(&content_rules),
        page_facts: page_facts.as_ptr(),
    };

    let mut data: *mut u8 = ptr::null_mut();
    let mut len: usize = 0;
    let mut is_wide: c_int = 0;
    let mut facts = ptr::null_mut();
    let mut unread = ptr::null_mut();

    let rc = unsafe {
        ffi::wk_render_pdf(
            c_url.as_ptr(),
            &c_opts,
            &mut data,
            &mut len,
            &mut is_wide,
            &mut facts,
            &mut unread,
        )
    };

    if rc != 0 {
        return Err(match rc {
            -1 => RenderError::BackendUnavailable(last_error()),
            -2 => RenderError::RenderFailed(format!("page load failed: {}", last_error())),
            -3 => RenderError::RenderFailed(last_error()),
            _ => RenderError::Io(std::io::Error::other(last_error())),
        });
    }

    if data.is_null() || len == 0 {
        return Err(RenderError::RenderFailed(
            "WebKit produced empty output".into(),
        ));
    }

    let bytes = unsafe { std::slice::from_raw_parts(data, len).to_vec() };
    unsafe { ffi::wk_free(data.cast()) };

    let scale = if is_wide != 0 {
        wide_scale
    } else {
        scale.normal
    };
    let facts = take_string(facts);
    let facts = facts.and_then(|facts| PageFacts::read(&facts, &opts.scale, &opts.geometry));
    let unread = take_string(unread).unwrap_or_default();
    Ok(PrintedPage::new(bytes, scale, facts, unread.lines()))
}

/// Stub when native WebKit was not found at build time.
#[cfg(not(has_webkit))]
pub fn webkit_print_to_pdf(
    _input: &HtmlInput,
    _opts: &WebkitPdfOptions,
) -> Result<PrintedPage, RenderError> {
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
    /// Milliseconds to wait after page load for JavaScript to settle.
    pub js_delay: u32,
    /// Whether the page may run JavaScript.
    pub enable_javascript: bool,
    /// The local files that the page may use.
    pub files: FileAccess,
}

impl WebkitRenderer {
    pub fn new() -> Self {
        Self {
            viewport_width: 1024,
            viewport_height: 0,
            smart_width: true,
            js_delay: 200,
            enable_javascript: true,
            files: FileAccess::default(),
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

        let mut data: *mut u8 = ptr::null_mut();
        let mut len: usize = 0;

        let rc = unsafe {
            ffi::wk_render_png(
                c_url.as_ptr(),
                self.viewport_width as c_int,
                self.viewport_height as c_int,
                self.smart_width as c_int,
                self.js_delay as c_int,
                self.enable_javascript as c_int,
                pointer_or_null(&content_rules),
                &mut data,
                &mut len,
            )
        };

        if rc != 0 {
            return Err(match rc {
                -1 => RenderError::BackendUnavailable(last_error()),
                -2 => RenderError::RenderFailed(format!("page load failed: {}", last_error())),
                -3 => RenderError::RenderFailed(last_error()),
                _ => RenderError::Io(std::io::Error::other(last_error())),
            });
        }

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
            warnings: Vec::new(),
        })
    }

    #[cfg(not(has_webkit))]
    fn render(&self, _input: &HtmlInput) -> Result<RenderedPage, RenderError> {
        Err(RenderError::BackendUnavailable(NOT_AVAILABLE.into()))
    }
}
