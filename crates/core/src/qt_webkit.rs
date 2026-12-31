//! Bindings to the Qt WebEngine rendering backend.
//!
//! This module is compiled only when the `qt-webkit` Cargo feature is enabled.
//! It is the `cxx` bridge to the C++ implementation in `webkit_renderer.cpp`;
//! [`crate::HeadlessRenderer`] is the safe interface the rest of the port uses.
//!
//! Qt 6 with the `WebEngineWidgets` module must be installed on the build host.

use crate::file_access::FileGuard;

#[cxx::bridge(namespace = "wkhtmltopdf")]
mod ffi {
    extern "Rust" {
        type FileGuard;

        /// Whether the page may load this URL.
        fn allows(self: &FileGuard, url: &str) -> bool;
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
        /// Evaluated in order as soon as the page has loaded.
        run_scripts: Vec<String>,
        /// When not empty, wait until `window.status` is this string.
        window_status: String,
        /// Milliseconds to wait after all of the above.
        js_delay_ms: u32,
        /// Keep Chromium's process sandbox.  Only the first request of a
        /// process can turn it off, because the engine starts once.
        sandbox: bool,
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
    }

    struct QtPrintedPage {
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
        ) -> Result<Vec<u8>>;

        /// `screen_styles` is the script that makes the page print with its
        /// screen styles, or empty to print it with its print styles.
        /// `page_facts` is a script that is evaluated before the page prints.
        fn render_pdf(
            request: &QtPageRequest,
            options: &QtPrintOptions,
            screen_styles: &str,
            page_facts: &str,
            files: &FileGuard,
        ) -> Result<QtPrintedPage>;
    }
}

pub use ffi::{
    render_pdf, render_png, QtImageGeometry, QtPageRequest, QtPdfGeometry, QtPrintOptions,
};
