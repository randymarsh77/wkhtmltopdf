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
use serde_json::json;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;
use thiserror::Error;
use wkhtmltopdf_settings::{LoadPage, Web};

use crate::appearance::Appearance;
use crate::file_access::FileAccess;
use crate::load_error::LoadError;
use crate::requests::PageRequests;
#[cfg(feature = "qt-webkit")]
use crate::requests::Requests;
#[cfg(feature = "qt-webkit")]
use crate::scale::EngineScale;
use crate::scale::PrintScale;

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
    /// The same, and what comes after the `?` in its URL.
    FileWithQuery(PathBuf, String),
}

/// The characters of a file path that mean something else in a URL, or that all
/// browsers escape.
pub(crate) const NOT_IN_A_PATH: &AsciiSet = &CONTROLS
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

/// These and those that some programs take in a URL and others do not.
pub(crate) const NOT_IN_ANY_PATH: &AsciiSet = &NOT_IN_A_PATH
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'|');

impl HtmlInput {
    /// Return the URL string that the browser should navigate to.
    ///
    /// For `Url` variants the string is returned as-is.  For `File` variants
    /// it is the `file://` URL of the absolute path, with the characters that
    /// mean something in a URL escaped.
    pub fn to_url_string(&self) -> String {
        match self {
            HtmlInput::Url(url) => url.clone(),
            HtmlInput::File(path) => path_url(path, NOT_IN_ANY_PATH),
            HtmlInput::FileWithQuery(path, query) => {
                format!("{}?{query}", path_url(path, NOT_IN_ANY_PATH))
            }
        }
    }

    /// The same page with something more in the query of its URL.
    pub fn with_query(&self, query: &str) -> Self {
        match self {
            HtmlInput::Url(url) => {
                let (page, fragment) = match url.find('#') {
                    Some(start) => url.split_at(start),
                    None => (url.as_str(), ""),
                };
                let separator = if page.contains('?') { '&' } else { '?' };
                HtmlInput::Url(format!("{page}{separator}{query}{fragment}"))
            }
            HtmlInput::File(path) => HtmlInput::FileWithQuery(path.clone(), query.into()),
            HtmlInput::FileWithQuery(path, first) => {
                HtmlInput::FileWithQuery(path.clone(), format!("{first}&{query}"))
            }
        }
    }

    /// The path of a local file.
    pub fn path(&self) -> Option<&Path> {
        match self {
            HtmlInput::Url(_) => None,
            HtmlInput::File(path) | HtmlInput::FileWithQuery(path, _) => Some(path),
        }
    }
}

/// The `file://` URL of a path, with these characters escaped.
pub(crate) fn path_url(path: &Path, escaped: &'static AsciiSet) -> String {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let path = path.as_os_str().as_encoded_bytes();
    if cfg!(windows) {
        // C:\dir\page.html is file:///C:/dir/page.html.
        let path: Vec<u8> = path
            .iter()
            .map(|byte| if *byte == b'\\' { b'/' } else { *byte })
            .collect();
        format!("file:///{}", percent_encode(&path, escaped))
    } else {
        format!("file://{}", percent_encode(path, escaped))
    }
}

/// What happens in a page between its load and its print, in the order of the
/// original.
#[cfg_attr(not(has_webkit), allow(dead_code))]
pub(crate) struct AfterLoad<'a> {
    /// Scripts that see what those of the page see.
    pub run_scripts: &'a [String],
    /// Wait until `window.status` is this.
    pub window_status: Option<&'a str>,
    /// More time after all that.
    pub js_delay: Duration,
}

impl<'a> AfterLoad<'a> {
    /// Where the page may not run scripts there are no others either, and nothing
    /// ever changes its status.
    pub(crate) fn new(
        enable_javascript: bool,
        run_scripts: &'a [String],
        window_status: &'a Option<String>,
        js_delay_ms: u32,
    ) -> Self {
        let status = window_status.as_deref().filter(|status| !status.is_empty());
        Self {
            run_scripts: if enable_javascript { run_scripts } else { &[] },
            window_status: status.filter(|_| enable_javascript),
            js_delay: Duration::from_millis(js_delay_ms.into()),
        }
    }

    /// For the user, because the page looks as if the script had not been given.
    pub(crate) fn warning(error: &str) -> String {
        format!("a script of --run-script failed: {error}")
    }
}

/// How many pages an engine has open at the same time.  Each waits for its scripts, and
/// that is most of the time a small one takes.
pub(crate) const OPEN_PAGES: usize = 8;

/// What came of each of several pages, in their order: what was printed, or why the page
/// did not load.  Where the caller wants to stop at an error, the first one is the last
/// there is.
pub type PrintedPages = Vec<Result<PrintedPage, LoadError>>;

/// What came of a page that is the only one.
pub(crate) fn the_only_page(mut pages: PrintedPages) -> Result<PrintedPage, RenderError> {
    let page = pages.pop();
    let page = page.unwrap_or_else(|| unreachable!("there is one for each page"));
    page.map_err(RenderError::LoadFailed)
}

/// The output of a successful render operation.
#[derive(Debug, Clone)]
pub struct RenderedPage {
    /// Raw bytes of the rendered output (e.g. a PNG screenshot).
    pub bytes: Vec<u8>,
    /// MIME type of the rendered output (e.g. `"image/png"`).
    pub mime_type: String,
    /// What the engine could not do as it was asked to, for the user.
    pub warnings: Vec<String>,
    /// The error that this is the page of, if the server sent one.
    pub load_error: Option<LoadError>,
    /// The parts of the page that did not load, such as pictures.
    pub missing_parts: Vec<LoadError>,
}

/// A page that has been printed.
#[derive(Debug, Clone)]
pub struct PrintedPage {
    /// The PDF document.
    pub pdf: Vec<u8>,
    /// What the document has to be scaled by to fit the paper that was asked
    /// for: see [`crate::scale`].
    pub scale: f64,
    /// `None` if the engine did not say.
    pub facts: Option<PageFacts>,
    /// What the engine could not do as it was asked to, for the user.
    pub warnings: Vec<String>,
    /// The error that this is the page of, if the server sent one.
    pub load_error: Option<LoadError>,
    /// The parts of the page that did not load, such as pictures.
    pub missing_parts: Vec<LoadError>,
}

/// What a page says about itself when it is printed.
#[derive(Debug, Clone, PartialEq)]
pub struct PageFacts {
    /// Empty if it has none.
    pub title: String,
    /// Where its body ends on paper, in millimetres from its top.  On one page,
    /// that is how high it is.
    pub body_end_mm: f64,
    /// Its headings with text, in the order of the document, if they were asked
    /// for.  Some may not be visible, and then have no mark in the PDF.
    pub headings: Vec<Heading>,
    /// The names of its anchors that start with [`ANCHOR_PREFIX`], if headings were
    /// asked for.
    pub anchors: Vec<String>,
    /// Its links, from engines that do not write all of them into the PDF.
    pub links: Vec<LinkTarget>,
    /// How many elements [`LinkTarget::Element`] counts.
    pub element_count: usize,
    /// Whether there is anything in the PDF that says where things are, and that
    /// has to be removed: [`Marks`] or [`RULERS`].
    pub has_marks: bool,
    /// Its URL without what comes after a `#`, as the engine writes it.
    pub url: String,
    /// The names that were asked for and are on the page, and the index of the
    /// element that has each.
    pub names: Vec<(String, usize)>,
}

/// A heading of a page.
#[derive(Debug, Clone, PartialEq)]
pub struct Heading {
    /// 1 for `<h1>`.
    pub level: u32,
    pub text: String,
    /// Where its box is, in points: how far it starts to the right of its mark and
    /// below it, how wide and how high it is.
    pub area: [f64; 4],
}

/// Where a link leads.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LinkTarget {
    /// To another document.
    Url(String),
    /// To the start of the same one.
    Top,
    /// To an element of the same one, by its index.  It may not be visible.
    Element(usize),
}

/// How things of a page are marked in the PDF.  No engine says which page a
/// heading is on, so there is a mark at the top left of each one.  Whoever asks
/// for them has to look for both kinds, and to remove the links.
///
/// First come the headings and then [`PageFacts::anchors`], a square each, then all
/// boxes of each of [`PageFacts::links`], and then the elements that
/// [`LinkTarget::Element`] counts.
///
/// Neither is in the PDF for what is clipped away, or has a CSS filter, which
/// engines print as a picture.
#[derive(Clone, Copy)]
pub(crate) enum Marks {
    /// Links to [`MARK_SCHEME`] and the number of the mark.  For Chromium, which
    /// also writes the links and the places of names itself.  The places are
    /// wrong, so [`RULERS`] are on the page as well.
    Links,
    /// Areas, or lines around them, of the colour that is one more than the
    /// number of the mark, and of the opacity [`MARK_OPACITY`], which nobody sees.  For WebKit: WebKitGTK
    /// writes no links, and on macOS they are lost where a page has layers.
    ///
    /// So the links are marked too.
    #[cfg_attr(not(has_webkit), allow(dead_code))]
    Areas,
}

/// How the names start that the original gives to headings and to their entries in
/// the table of contents, for links between them.
pub const ANCHOR_PREFIX: &str = "__WKANCHOR_";

/// The scheme of the links that mark headings.
pub const MARK_SCHEME: &str = "wkhtmltopdf-heading";

/// The names of two links to themselves, one below the other on the first page.
///
/// Chromium writes the places of names without the margins and without the scale of
/// the print, but the areas of links as they are.  These have both, so they tell
/// where the other places are.
pub const RULERS: [&str; 2] = ["wkhtmltopdf-ruler-0", "wkhtmltopdf-ruler-1"];

/// The opacity of the areas that are marks.  It is the lowest that there is.
pub const MARK_OPACITY: f64 = 1.0 / 255.0;

/// The green and the blue of the gradients that say how opaque another one is: see
/// `gradient_alphas.js`.  Their red is its opacity.
pub const OPACITY_GRADIENT: [u8; 2] = [7, 203];

/// The same for the gradients that say that what they are in is a CSS mask.  They have
/// no red.
pub const MASK_GRADIENT: [u8; 2] = [11, 203];

/// Puts gradients of these colours on a page before it prints.  Whoever prints it has
/// to take them out of the PDF.
#[cfg(all(has_webkit, target_os = "macos"))]
pub(crate) fn gradient_alphas_script() -> String {
    let rest = |[green, blue]: [u8; 2]| format!("{green}, {blue}");
    include_str!("gradient_alphas.js")
        .replace("OPACITY_REST", &rest(OPACITY_GRADIENT))
        .replace("MASK_REST", &rest(MASK_GRADIENT))
}

/// Gives what [`PageFacts::read`] takes.
pub(crate) fn page_facts_script(
    marks: Marks,
    print_backgrounds: bool,
    find_headings: bool,
    find_names: &BTreeSet<String>,
) -> String {
    let mark_colour = match marks {
        Marks::Links => "null".into(),
        Marks::Areas => format!(
            "index => {{ const colour = index + 1; return `rgba(${{colour >> 16}}, \
             ${{colour >> 8 & 255}}, ${{colour & 255}}, {MARK_OPACITY})`; }}"
        ),
    };
    include_str!("page_facts.js")
        .replace("MARK_COLOUR;", &format!("{mark_colour};"))
        .replace("PRINT_BACKGROUNDS;", &format!("{print_backgrounds};"))
        .replace("FIND_HEADINGS;", &format!("{find_headings};"))
        .replace("ANCHOR_PREFIX", ANCHOR_PREFIX)
        .replace("MARK_SCHEME", MARK_SCHEME)
        .replace("RULERS", &json!(RULERS).to_string())
        .replace("PAGE_SIZE", PAGE_SIZE_SCRIPT)
        // The last one, because a name can be like one of the others.
        .replace("FIND_NAMES;", &format!("{};", json!(find_names)))
}

impl PageFacts {
    /// `answer` is that of [`page_facts_script`] before the page was printed.
    pub(crate) fn read(answer: &str, scale: &PrintScale, geometry: &PageGeometry) -> Option<Self> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Answer {
            width: f64,
            body_end: f64,
            title: String,
            headings: Vec<(u32, String, [f64; 4])>,
            anchors: Vec<String>,
            links: Vec<LinkTarget>,
            element_count: usize,
            has_marks: bool,
            url: String,
            names: Vec<(String, usize)>,
        }
        let answer: Answer = serde_json::from_str(answer).ok()?;
        let pixel = scale.points_per_pixel(geometry, answer.width);
        let headings = answer.headings.into_iter();
        let headings = headings.map(|(level, text, area)| Heading {
            level,
            text,
            area: area.map(|pixels| pixels * pixel),
        });
        Some(Self {
            title: answer.title,
            body_end_mm: answer.body_end * pixel * 25.4 / 72.0,
            headings: headings.collect(),
            anchors: answer.anchors,
            links: answer.links,
            element_count: answer.element_count,
            has_marks: answer.has_marks,
            url: answer.url,
            names: answer.names,
        })
    }
}

impl PrintedPage {
    /// `unread` are the URLs that `screen_styles.js` could not do anything
    /// about.
    pub(crate) fn new<'a>(
        pdf: Vec<u8>,
        scale: f64,
        facts: Option<PageFacts>,
        unread: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        let warnings = unread.into_iter().map(unread_warning).collect();
        Self {
            pdf,
            scale,
            facts,
            warnings,
            load_error: None,
            missing_parts: Vec::new(),
        }
    }

    pub(crate) fn with_warnings(mut self, warnings: Vec<String>) -> Self {
        self.warnings.extend(warnings);
        self
    }

    pub(crate) fn with_load_error(mut self, load_error: Option<LoadError>) -> Self {
        self.load_error = load_error;
        self
    }

    pub(crate) fn with_missing_parts(mut self, missing_parts: Vec<LoadError>) -> Self {
        // There is nothing to read, and so nothing that applies.
        for part in &missing_parts {
            let unread = unread_warning(&part.url);
            self.warnings.retain(|warning| *warning != unread);
        }
        self.missing_parts = missing_parts;
        self
    }
}

fn unread_warning(url: &str) -> String {
    format!("print styles may apply in {url}, which could not be read")
}

/// Gives the width and height of all of the page.  A page that cannot be
/// scrolled sideways is as wide as its view, whatever sticks out of it.
/// The same as `WK_PAGE_SIZE_SCRIPT` in webkit_render.h.
pub(crate) const PAGE_SIZE_SCRIPT: &str = "(() => {
    const root = document.documentElement;
    const page = document.scrollingElement || root;
    const styles = [root, document.body].filter(Boolean)
        .map(element => getComputedStyle(element).overflowX);
    const overflow = styles.find(value => value !== 'visible');
    const isFixed = overflow === 'hidden' || overflow === 'clip';
    return [isFixed ? page.clientWidth : page.scrollWidth, page.scrollHeight];
})()";

/// Makes a page print with its screen styles in engines that have no setting
/// for it.
#[cfg(any(has_webkit, feature = "qt-webkit"))]
pub(crate) const SCREEN_STYLES_SCRIPT: &str = include_str!("screen_styles.js");

/// The view for a picture of all of a page that is higher the higher its view
/// is, in CSS pixels.
///
/// Otherwise the view is made as high as the page, as the original does it.  But
/// a block of `100vh`, which the original does not know, would then push what
/// comes after it out of the picture.
pub(crate) const SCREEN_HEIGHT: i32 = 768;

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
    /// There is nothing of the page.
    #[error("{0}")]
    LoadFailed(LoadError),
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

impl PageGeometry {
    /// The paper that becomes this one when it is scaled.
    pub(crate) fn before_scaling(&self, scale: f64) -> Self {
        Self {
            page_width_mm: self.page_width_mm / scale,
            page_height_mm: self.page_height_mm / scale,
            margin_top_mm: self.margin_top_mm / scale,
            margin_right_mm: self.margin_right_mm / scale,
            margin_bottom_mm: self.margin_bottom_mm / scale,
            margin_left_mm: self.margin_left_mm / scale,
        }
    }

    /// Width and height of what is between the margins, in points.
    pub(crate) fn content_points(&self) -> (f64, f64) {
        let points = |mm: f64| mm * 72.0 / 25.4;
        (
            points(self.page_width_mm - self.margin_left_mm - self.margin_right_mm),
            points(self.page_height_mm - self.margin_top_mm - self.margin_bottom_mm),
        )
    }

    /// Style sheet that makes the options win over the page's own `@page` rules.
    /// It has no quotes and no newlines.
    pub(crate) fn css(&self) -> String {
        format!(
            "@page {{ size: {}mm {}mm !important; margin: {}mm {}mm {}mm {}mm !important }}",
            self.page_width_mm,
            self.page_height_mm,
            self.margin_top_mm,
            self.margin_right_mm,
            self.margin_bottom_mm,
            self.margin_left_mm,
        )
    }
}

impl Default for PageGeometry {
    /// A4 with margins of 10 mm.
    fn default() -> Self {
        Self {
            page_width_mm: 210.0,
            page_height_mm: 297.0,
            margin_top_mm: 10.0,
            margin_right_mm: 10.0,
            margin_bottom_mm: 10.0,
            margin_left_mm: 10.0,
        }
    }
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
    /// How the page looks.
    pub appearance: Appearance,
    /// Print with the page's print styles instead of its screen styles.
    pub print_media_type: bool,
    /// Find the headings of a page that is printed: see [`PageFacts::headings`].
    pub find_headings: bool,
    /// Find what has these names on it: see [`PageFacts::names`].
    pub find_names: BTreeSet<String>,
    /// How large a printed page is.
    pub scale: PrintScale,
    /// The local files that the page may use.
    pub files: FileAccess,
    /// What goes along with its requests.
    pub requests: PageRequests,
    /// Allow browser plugins.
    pub enable_plugins: bool,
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
            appearance: Appearance::default(),
            print_media_type: false,
            find_headings: false,
            find_names: BTreeSet::new(),
            scale: PrintScale::default(),
            files: FileAccess::default(),
            requests: PageRequests::default(),
            enable_plugins: false,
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
    /// The options it follows are listed by
    /// [`crate::options::followed_page_options`].  Those for [`Self::appearance`] are
    /// up to the caller, who has the [`crate::UserStyles`] that it needs.
    pub fn from_settings(web: &Web, load: &LoadPage) -> Result<Self, RenderError> {
        Ok(Self {
            enable_javascript: web.enable_javascript,
            js_delay: load.js_delay,
            run_scripts: load.run_script.clone(),
            window_status: load.window_status.clone(),
            debug_javascript: load.debug_javascript,
            print_media_type: load.print_media_type,
            scale: PrintScale::from_settings(web, load)?,
            files: FileAccess::from_settings(load),
            requests: PageRequests::from_settings(load),
            enable_plugins: web.enable_plugins,
            ..Self::new()
        })
    }

    /// Render the given HTML input to a PDF document.
    pub fn print_to_pdf(
        &self,
        input: &HtmlInput,
        geometry: &PageGeometry,
    ) -> Result<PrintedPage, RenderError> {
        let inputs = std::slice::from_ref(input);
        the_only_page(self.print_all_to_pdf(inputs, geometry, true)?)
    }

    /// The same for several, each to a document of its own: see [`PrintedPages`].
    pub fn print_all_to_pdf(
        &self,
        inputs: &[HtmlInput],
        geometry: &PageGeometry,
        stop_at_error: bool,
    ) -> Result<PrintedPages, RenderError> {
        inputs.iter().try_for_each(check_url_scheme)?;

        #[cfg(feature = "qt-webkit")]
        {
            let scale = self.scale.paper(geometry, EngineScale::CHROMIUM);
            // Without a limit for wide pages both papers are the same.
            let (wide_from, wide_scale) = scale.wide.unwrap_or((0.0, scale.normal));
            let paper = |scale: f64| {
                let paper = geometry.before_scaling(scale);
                crate::qt_webkit::QtPdfGeometry {
                    page_width_mm: paper.page_width_mm,
                    page_height_mm: paper.page_height_mm,
                    margin_top_mm: paper.margin_top_mm,
                    margin_right_mm: paper.margin_right_mm,
                    margin_bottom_mm: paper.margin_bottom_mm,
                    margin_left_mm: paper.margin_left_mm,
                }
            };
            let (view_width, view_height) = self.scale.view(geometry);
            let options = crate::qt_webkit::QtPrintOptions {
                paper: paper(scale.normal),
                wide_paper: paper(wide_scale),
                wide_from: wide_from.ceil() as i32,
                view_width,
                view_height,
                open_pages: OPEN_PAGES,
                stop_at_error,
            };
            let screen_styles = if self.print_media_type {
                ""
            } else {
                SCREEN_STYLES_SCRIPT
            };
            let style_sheet = self.appearance.style_sheet_to_print(self.print_media_type);
            let pages = inputs.iter().map(|input| {
                let requests = self.requests.for_page(input)?;
                Ok(crate::qt_webkit::QtPage {
                    request: self.request(input, &requests, style_sheet.clone()),
                    files: self.files.guard(input),
                    requests,
                })
            });
            let pages = pages.collect::<Result<Vec<_>, RenderError>>()?;
            let pages = crate::qt_webkit::QtPages(pages);
            let printed = crate::qt_webkit::render_pdfs(
                &pages,
                &options,
                screen_styles,
                &page_facts_script(
                    Marks::Links,
                    self.appearance.print_backgrounds,
                    self.find_headings,
                    &self.find_names,
                ),
            )
            .map_err(|e| RenderError::RenderFailed(e.to_string()))?;

            let printed = printed.into_iter().zip(&pages.0).map(|(printed, page)| {
                let load_error = match printed.answer.check(&page.request.url) {
                    Err(RenderError::LoadFailed(error)) => return Ok(Err(error)),
                    checked => checked?,
                };
                let missing_parts = printed.answer.missing_parts(&page.files);
                let scale = if printed.is_wide {
                    wide_scale
                } else {
                    scale.normal
                };
                let facts = PageFacts::read(&printed.facts, &self.scale, geometry);
                let unread = printed.unread.iter().map(String::as_str);
                Ok(Ok(PrintedPage::new(printed.pdf, scale, facts, unread)
                    .with_warnings(page.requests.warnings(true))
                    .with_warnings(page.files.warnings())
                    .with_load_error(load_error)
                    .with_missing_parts(missing_parts)))
            });
            printed.collect()
        }

        #[cfg(not(feature = "qt-webkit"))]
        {
            let _ = (geometry, stop_at_error);
            Err(RenderError::BackendUnavailable(NOT_AVAILABLE.into()))
        }
    }

    #[cfg(feature = "qt-webkit")]
    fn request(
        &self,
        input: &HtmlInput,
        requests: &Requests,
        style_sheet: Option<String>,
    ) -> crate::qt_webkit::QtPageRequest {
        let url = input.to_url_string();
        let appearance = &self.appearance;
        let script = |css: &str| Appearance::style_script(css);
        crate::qt_webkit::QtPageRequest {
            requests: crate::qt_webkit::QtRequests::new(requests, &url),
            url,
            enable_javascript: self.enable_javascript,
            debug_javascript: self.debug_javascript,
            load_images: appearance.load_images,
            print_backgrounds: appearance.print_backgrounds,
            enable_plugins: self.enable_plugins,
            minimum_font_size: appearance.minimum_font_size.unwrap_or(0),
            default_encoding: appearance.default_encoding.unwrap_or_default().into(),
            style_script: style_sheet.as_deref().map_or(String::new(), script),
            find_missing: crate::load_error::missing_parts_script(
                "text => console.log('TOKEN' + text)",
            ),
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
        {
            let guard = self.files.guard(input);
            let geometry = crate::qt_webkit::QtImageGeometry {
                width: self.viewport_width,
                height: self.viewport_height,
                smart_width: self.smart_width,
            };
            let requests = self.requests.for_page(input)?;
            let request = self.request(input, &requests, self.appearance.style_sheet());
            let picture = crate::qt_webkit::render_png(&request, &geometry, &guard, &requests)
                .map_err(|e| RenderError::RenderFailed(e.to_string()))?;
            Ok(RenderedPage {
                load_error: picture.answer.check(&input.to_url_string())?,
                missing_parts: picture.answer.missing_parts(&guard),
                bytes: picture.png,
                mime_type: "image/png".to_string(),
                warnings: [requests.warnings(true), guard.warnings()].concat(),
            })
        }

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
        let input = HtmlInput::File(PathBuf::from("/tmp/100% #1?[a].html"));
        assert_eq!(
            input.to_url_string(),
            "file:///tmp/100%25%20%231%3F%5Ba%5D.html"
        );
    }

    #[test]
    fn a_query_goes_before_the_fragment() {
        let url = |url: &str| {
            HtmlInput::Url(url.into())
                .with_query("page=1")
                .to_url_string()
        };
        assert_eq!(url("http://a/b"), "http://a/b?page=1");
        assert_eq!(url("http://a/b?c=d#e?f"), "http://a/b?c=d&page=1#e?f");
        let file = HtmlInput::File(PathBuf::from("/tmp/a?.html"));
        let url = file.with_query("page=1").with_query("b=2").to_url_string();
        assert!(url.ends_with("/tmp/a%3F.html?page=1&b=2"), "{url}");
    }

    #[test]
    fn what_a_page_says_is_read() {
        let read = |answer| PageFacts::read(answer, &PrintScale::default(), &A4);
        let answer = r#"{"width": 1000, "bodyEnd": 100.5, "title": "A \"title\"",
                         "headings": [[2, "One", [-10, 0, 100, 50]]], "anchors": ["a"],
                         "links": [{"url": "http://a/"}, "top", {"element": 0}],
                         "elementCount": 1, "hasMarks": true, "url": "http://b/",
                         "names": [["n", 0]]}"#;
        let facts = read(answer).expect("facts");
        assert_eq!(facts.title, "A \"title\"");
        let [heading] = &facts.headings[..] else {
            panic!("{facts:?}");
        };
        assert_eq!((heading.level, &heading.text[..]), (2, "One"));
        assert_eq!(heading.area[1], 0.0);
        assert!((heading.area[0] + 5.3775).abs() < 0.01, "{heading:?}");
        assert!((heading.area[2] - 53.775).abs() < 0.1, "{heading:?}");
        assert_eq!(facts.anchors, ["a"]);
        let url = LinkTarget::Url("http://a/".into());
        assert_eq!(facts.links, [url, LinkTarget::Top, LinkTarget::Element(0)]);
        assert_eq!(facts.element_count, 1);
        assert!(facts.has_marks);
        assert_eq!(facts.url, "http://b/");
        assert_eq!(facts.names, [("n".into(), 0)]);
        // The page is wider than the paper: see the tests of `scale`.
        let height = 100.5 * 0.53775 * 25.4 / 72.0;
        assert!((facts.body_end_mm - height).abs() < 0.05, "{facts:?}");
        assert_eq!(read(""), None);
    }

    const A4: PageGeometry = PageGeometry {
        page_width_mm: 210.0,
        page_height_mm: 297.0,
        margin_top_mm: 10.0,
        margin_right_mm: 10.0,
        margin_bottom_mm: 10.0,
        margin_left_mm: 10.0,
    };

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
            warnings: Vec::new(),
            load_error: None,
            missing_parts: Vec::new(),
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
