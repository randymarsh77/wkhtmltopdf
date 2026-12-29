//! Headless rendering abstraction layer.
//!
//! This module defines the [`Renderer`] trait, the [`HtmlInput`] enum that
//! describes what to render, the [`RenderedPage`] type that holds the output,
//! and [`HeadlessRenderer`] which implements the renderer interface.
//!
//! [`HeadlessRenderer`] is the Qt WebEngine backend, which is part of builds
//! with the `qt-webkit` feature.  Without the feature it returns
//! [`RenderError::BackendUnavailable`].

use percent_encoding::{percent_encode, AsciiSet, CONTROLS};
use std::path::PathBuf;
use thiserror::Error;
use wkhtmltopdf_settings::{LoadErrorHandling, LoadPage, ProxyType, Web};

// ---------------------------------------------------------------------------
// Input / output types
// ---------------------------------------------------------------------------

/// The HTML source to be rendered: either a remote URL or a local file path.
#[derive(Debug, Clone)]
pub enum HtmlInput {
    /// An HTTP or HTTPS URL.
    Url(String),
    /// A path to a local HTML file.
    File(PathBuf),
}

/// The characters of a file path that a URL cannot hold as they are.
const NOT_IN_A_PATH: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}');

impl HtmlInput {
    /// Return the URL string that the browser should navigate to.
    ///
    /// For `Url` variants the string is returned as-is.  For `File` variants
    /// it is the `file://` URL of the absolute path, with the characters that
    /// mean something in a URL escaped.
    pub fn to_url_string(&self) -> String {
        match self {
            HtmlInput::Url(url) => url.clone(),
            HtmlInput::File(path) => {
                let path = std::path::absolute(path).unwrap_or_else(|_| path.clone());
                let path = path.as_os_str().as_encoded_bytes();
                if cfg!(windows) {
                    // C:\dir\page.html is file:///C:/dir/page.html.
                    let path: Vec<u8> = path
                        .iter()
                        .map(|byte| if *byte == b'\\' { b'/' } else { *byte })
                        .collect();
                    format!("file:///{}", percent_encode(&path, NOT_IN_A_PATH))
                } else {
                    format!("file://{}", percent_encode(path, NOT_IN_A_PATH))
                }
            }
        }
    }
}

/// The output of a successful render operation.
#[derive(Debug, Clone)]
pub struct RenderedPage {
    /// Raw bytes of the rendered output (e.g. a PNG screenshot).
    pub bytes: Vec<u8>,
    /// MIME type of the rendered output (e.g. `"image/png"`).
    pub mime_type: String,
}

// ---------------------------------------------------------------------------
// Error type
// ---------------------------------------------------------------------------

/// Errors that can occur during rendering.
#[derive(Debug, Error)]
pub enum RenderError {
    /// The headless browser backend could not be launched or is unavailable.
    #[error("browser backend unavailable: {0}")]
    BackendUnavailable(String),
    /// The page could not be rendered.
    #[error("render failed: {0}")]
    RenderFailed(String),
    /// An I/O error occurred (e.g. reading a local file).
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

// ---------------------------------------------------------------------------
// Renderer trait
// ---------------------------------------------------------------------------

/// Abstraction over a headless HTML rendering engine.
///
/// Implementors accept an [`HtmlInput`] (URL or local file) and return a
/// [`RenderedPage`] containing the raw output bytes together with their MIME
/// type.
pub trait Renderer {
    /// Render the given HTML input and return a page representation.
    fn render(&self, input: &HtmlInput) -> Result<RenderedPage, RenderError>;
}

// ---------------------------------------------------------------------------
// HeadlessRenderer – implementation backed by Qt WebEngine
// ---------------------------------------------------------------------------

/// A page to print on, in millimetres.  The margins are inside the page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PageGeometry {
    pub page_width_mm: f64,
    pub page_height_mm: f64,
    pub margin_top_mm: f64,
    pub margin_right_mm: f64,
    pub margin_bottom_mm: f64,
    pub margin_left_mm: f64,
}

/// The Qt WebEngine renderer: pictures through [`Renderer::render`] and PDF
/// through [`HeadlessRenderer::print_to_pdf`].
///
/// # Feature-gated behaviour
///
/// * **With `qt-webkit`**: pages are rendered by Qt WebEngine (see
///   `webkit_renderer.cpp`).  Qt 6 with the `WebEngineWidgets` module must be
///   installed on the build host.  No display server is needed.
/// * **Without `qt-webkit`** (default): both return
///   [`RenderError::BackendUnavailable`] after validating the input URL scheme.
///
/// The other engines are [`crate::WebkitRenderer`] and
/// [`crate::ChromeRenderer`].
///
/// # Threads
///
/// Any thread may call, and calls are served one at a time.  On macOS, Qt can
/// be used from the main thread only and other threads get an error.
///
/// # Example
/// ```
/// use wkhtmltopdf_core::renderer::{HeadlessRenderer, HtmlInput, Renderer, RenderError};
///
/// let renderer = HeadlessRenderer::new();
/// let input = HtmlInput::Url("ftp://example.com".into());
/// assert!(matches!(renderer.render(&input), Err(RenderError::RenderFailed(_))));
/// ```
pub struct HeadlessRenderer {
    /// When `true` the browser window is hidden (the normal operating mode).
    pub headless: bool,
    /// When `true` the rendering process runs inside the OS sandbox
    /// (Qt's process isolation).  Defaults to `true`.  Only set this to
    /// `false` when running in an environment where the kernel namespaces
    /// required by Qt's sandbox are unavailable (e.g. some container
    /// runtimes); doing so is not recommended in production.
    ///
    /// The engine starts once per process, so only the first call counts.
    pub sandbox: bool,
    /// When `false`, JavaScript execution is disabled in the rendered page.
    pub enable_javascript: bool,
    /// Milliseconds to wait after the page has loaded and `run_scripts` ran.
    pub js_delay: u32,
    /// JavaScript snippets to execute after the page has loaded.
    pub run_scripts: Vec<String>,
    /// Wait until `window.status` is this string.
    pub window_status: Option<String>,
    /// Write the page's console messages to stderr.
    pub debug_javascript: bool,
    /// Load the images of the page.
    pub load_images: bool,
    /// Print background colours and images.
    pub print_backgrounds: bool,
    /// Allow browser plugins.
    pub enable_plugins: bool,
    /// Minimum font size, or the engine's default.
    pub minimum_font_size: Option<i32>,
    /// Text encoding of pages that declare none, or the engine's default.
    pub default_encoding: Option<String>,
    /// Width of a picture in CSS pixels.
    pub viewport_width: i32,
    /// Height of a picture in CSS pixels; 0 takes the whole page.
    pub viewport_height: i32,
    /// Widen a picture when the page does not fit in `viewport_width`.
    pub smart_width: bool,
}

/// Why there is no Qt in this build.
#[cfg(not(feature = "qt-webkit"))]
const NOT_AVAILABLE: &str = "the Qt WebEngine backend is not part of this build; \
     rebuild with `--features qt-webkit`";

impl HeadlessRenderer {
    /// Create a new `HeadlessRenderer` with headless mode and sandbox enabled.
    pub fn new() -> Self {
        Self {
            headless: true,
            sandbox: true,
            enable_javascript: true,
            js_delay: 200,
            run_scripts: Vec::new(),
            window_status: None,
            debug_javascript: false,
            load_images: true,
            print_backgrounds: true,
            enable_plugins: false,
            minimum_font_size: None,
            default_encoding: None,
            viewport_width: 1024,
            viewport_height: 0,
            smart_width: true,
        }
    }

    /// Create a `HeadlessRenderer` with explicit JavaScript settings.
    pub fn with_js_settings(
        enable_javascript: bool,
        js_delay: u32,
        run_scripts: Vec<String>,
    ) -> Self {
        Self {
            enable_javascript,
            js_delay,
            run_scripts,
            ..Self::new()
        }
    }

    /// Create a `HeadlessRenderer` that follows a page's settings.
    ///
    /// Settings it has no support for are listed by
    /// [`HeadlessRenderer::ignored_options`].  It is an error when ignoring one
    /// would expose what the user wants protected.
    pub fn from_settings(web: &Web, load: &LoadPage) -> Result<Self, RenderError> {
        if load.block_local_file_access {
            return Err(RenderError::RenderFailed(
                "the Qt backend cannot block access to local files yet \
                 (--disable-local-file-access)"
                    .into(),
            ));
        }
        Ok(Self {
            enable_javascript: web.enable_javascript,
            js_delay: load.js_delay,
            run_scripts: load.run_script.clone(),
            window_status: load.window_status.clone(),
            debug_javascript: load.debug_javascript,
            load_images: web.load_images,
            print_backgrounds: web.background,
            enable_plugins: web.enable_plugins,
            minimum_font_size: web.minimum_font_size,
            default_encoding: web.default_encoding.clone(),
            ..Self::new()
        })
    }

    /// The command line options behind the settings that differ from their
    /// default and that this renderer does not support.
    pub fn ignored_options(web: &Web, load: &LoadPage) -> Vec<&'static str> {
        let ssl_client = load.client_ssl_key_path.is_some()
            || load.client_ssl_key_password.is_some()
            || load.client_ssl_crt_path.is_some();
        [
            ("--allow", !load.allowed.is_empty()),
            (
                "--bypass-proxy-for",
                !load.bypass_proxy_for_hosts.is_empty(),
            ),
            ("--cache-dir", load.cache_dir.is_some()),
            ("--cookie", !load.cookies.is_empty()),
            ("--custom-header", !load.custom_headers.is_empty()),
            (
                "--disable-smart-shrinking",
                !web.enable_intelligent_shrinking,
            ),
            (
                "--load-error-handling",
                load.load_error_handling != LoadErrorHandling::Abort,
            ),
            (
                "--load-media-error-handling",
                load.media_load_error_handling != LoadErrorHandling::Ignore,
            ),
            ("--no-ssl-verify-host", !load.ssl_verify_host),
            ("--no-ssl-verify-peer", !load.ssl_verify_peer),
            ("--no-stop-slow-scripts", !load.stop_slow_scripts),
            ("--post", !load.post.is_empty()),
            ("--proxy", load.proxy.proxy_type != ProxyType::None),
            ("--proxy-hostname-lookup", load.proxy_hostname_lookup),
            ("--ssl-crt-path, --ssl-key-path", ssl_client),
            ("--user-style-sheet", web.user_style_sheet.is_some()),
            (
                "--username, --password",
                load.username.is_some() || load.password.is_some(),
            ),
            ("--zoom", load.zoom != 1.0),
        ]
        .into_iter()
        .filter_map(|(option, given)| given.then_some(option))
        .collect()
    }

    /// Render the given HTML input to a PDF document.
    pub fn print_to_pdf(
        &self,
        input: &HtmlInput,
        geometry: &PageGeometry,
    ) -> Result<Vec<u8>, RenderError> {
        check_url_scheme(input)?;

        #[cfg(feature = "qt-webkit")]
        return crate::qt_webkit::render_pdf(
            &self.request(input),
            &crate::qt_webkit::QtPdfGeometry {
                page_width_mm: geometry.page_width_mm,
                page_height_mm: geometry.page_height_mm,
                margin_top_mm: geometry.margin_top_mm,
                margin_right_mm: geometry.margin_right_mm,
                margin_bottom_mm: geometry.margin_bottom_mm,
                margin_left_mm: geometry.margin_left_mm,
            },
        )
        .map_err(|e| RenderError::RenderFailed(e.to_string()));

        #[cfg(not(feature = "qt-webkit"))]
        {
            let _ = geometry;
            Err(RenderError::BackendUnavailable(NOT_AVAILABLE.into()))
        }
    }

    #[cfg(feature = "qt-webkit")]
    fn request(&self, input: &HtmlInput) -> crate::qt_webkit::QtPageRequest {
        crate::qt_webkit::QtPageRequest {
            url: input.to_url_string(),
            enable_javascript: self.enable_javascript,
            debug_javascript: self.debug_javascript,
            load_images: self.load_images,
            print_backgrounds: self.print_backgrounds,
            enable_plugins: self.enable_plugins,
            minimum_font_size: self.minimum_font_size.unwrap_or(0),
            default_encoding: self.default_encoding.clone().unwrap_or_default(),
            run_scripts: self.run_scripts.clone(),
            window_status: self.window_status.clone().unwrap_or_default(),
            js_delay_ms: self.js_delay,
            sandbox: self.sandbox,
        }
    }
}

impl Default for HeadlessRenderer {
    fn default() -> Self {
        Self::new()
    }
}

/// Network URLs have to use an allowed scheme (http or https).
fn check_url_scheme(input: &HtmlInput) -> Result<(), RenderError> {
    match input {
        HtmlInput::Url(url) if !url.starts_with("http://") && !url.starts_with("https://") => {
            Err(RenderError::RenderFailed(format!(
                "unsupported URL scheme; only http:// and https:// are allowed: {url}"
            )))
        }
        _ => Ok(()),
    }
}

impl Renderer for HeadlessRenderer {
    fn render(&self, input: &HtmlInput) -> Result<RenderedPage, RenderError> {
        check_url_scheme(input)?;

        #[cfg(feature = "qt-webkit")]
        return crate::qt_webkit::render_png(
            &self.request(input),
            &crate::qt_webkit::QtImageGeometry {
                width: self.viewport_width,
                height: self.viewport_height,
                smart_width: self.smart_width,
            },
        )
        .map(|bytes| RenderedPage {
            bytes,
            mime_type: "image/png".to_string(),
        })
        .map_err(|e| RenderError::RenderFailed(e.to_string()));

        #[cfg(not(feature = "qt-webkit"))]
        Err(RenderError::BackendUnavailable(NOT_AVAILABLE.into()))
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_input_url_to_url_string() {
        let input = HtmlInput::Url("https://example.com".into());
        assert_eq!(input.to_url_string(), "https://example.com");
    }

    #[test]
    #[cfg(unix)]
    fn html_input_file_to_url_string() {
        let input = HtmlInput::File(PathBuf::from("/tmp/test.html"));
        assert_eq!(input.to_url_string(), "file:///tmp/test.html");
        let input = HtmlInput::File(PathBuf::from("/tmp/100% #1?.html"));
        assert_eq!(input.to_url_string(), "file:///tmp/100%25%20%231%3F.html");
    }

    #[test]
    #[cfg(windows)]
    fn html_input_file_to_url_string() {
        let input = HtmlInput::File(PathBuf::from(r"C:\tmp\#1.html"));
        assert_eq!(input.to_url_string(), "file:///C:/tmp/%231.html");
    }

    #[test]
    fn rendered_page_holds_bytes_and_mime_type() {
        let page = RenderedPage {
            bytes: vec![1, 2, 3],
            mime_type: "image/png".to_string(),
        };
        assert_eq!(page.bytes, vec![1, 2, 3]);
        assert_eq!(page.mime_type, "image/png");
    }

    #[test]
    fn headless_renderer_default_is_headless() {
        let renderer = HeadlessRenderer::default();
        assert!(renderer.headless);
        assert!(renderer.sandbox);
        assert!(renderer.enable_javascript);
        assert_eq!(renderer.js_delay, 200);
        assert!(renderer.run_scripts.is_empty());
    }

    #[test]
    fn headless_renderer_new_is_headless() {
        let renderer = HeadlessRenderer::new();
        assert!(renderer.headless);
        assert!(renderer.sandbox);
        assert!(renderer.enable_javascript);
        assert_eq!(renderer.js_delay, 200);
        assert!(renderer.run_scripts.is_empty());
    }

    #[test]
    fn headless_renderer_with_js_settings() {
        let renderer =
            HeadlessRenderer::with_js_settings(false, 500, vec!["console.log('test')".to_string()]);
        assert!(renderer.sandbox);
        assert!(!renderer.enable_javascript);
        assert_eq!(renderer.js_delay, 500);
        assert_eq!(renderer.run_scripts, vec!["console.log('test')"]);
    }

    #[test]
    fn headless_renderer_sandbox_can_be_disabled() {
        let mut renderer = HeadlessRenderer::new();
        renderer.sandbox = false;
        assert!(!renderer.sandbox);
    }

    #[test]
    fn render_rejects_non_http_url_scheme() {
        let renderer = HeadlessRenderer::new();
        let result = renderer.render(&HtmlInput::Url("ftp://example.com/file.html".into()));
        assert!(matches!(result, Err(RenderError::RenderFailed(_))));
    }

    #[test]
    fn render_rejects_javascript_url_scheme() {
        let renderer = HeadlessRenderer::new();
        let result = renderer.render(&HtmlInput::Url("javascript:alert(1)".into()));
        assert!(matches!(result, Err(RenderError::RenderFailed(_))));
    }

    #[test]
    #[cfg(not(feature = "qt-webkit"))]
    fn without_qt_the_backend_says_it_is_unavailable() {
        let renderer = HeadlessRenderer::new();
        let input = HtmlInput::Url("https://example.com".into());
        assert!(matches!(
            renderer.render(&input),
            Err(RenderError::BackendUnavailable(_))
        ));
    }
}
