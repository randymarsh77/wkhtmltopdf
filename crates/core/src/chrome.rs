//! Chrome headless rendering backend.
//!
//! This module provides [`ChromeRenderer`], a [`Renderer`] implementation that
//! uses a locally installed Chrome or Chromium binary in headless mode.
//!
//! It also provides [`chrome_print_to_pdf`], which prints a page to PDF.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};

use serde_json::json;

use crate::appearance::Appearance;
use crate::devtools::ChromePage;
use crate::file_access::FileAccess;
use crate::renderer::{
    page_facts_script, the_only_page, AfterLoad, HtmlInput, Marks, PageFacts, PageGeometry,
    PrintedPage, PrintedPages, RenderError, RenderedPage, Renderer, OPEN_PAGES, SCREEN_HEIGHT,
};
use crate::requests::PageRequests;
use crate::scale::{EngineScale, PrintScale};

/// Locate the Chrome / Chromium binary.
///
/// Resolution order:
/// 1. `CHROME_PATH` environment variable (explicit user override).
/// 2. Well-known binary names on `$PATH`: `chromium`, `chromium-browser`,
///    `google-chrome-stable`, `google-chrome`.
/// 3. The usual installation paths on macOS and Windows.
fn find_chrome() -> Result<PathBuf, RenderError> {
    // 1. Explicit env-var override.
    if let Ok(p) = std::env::var("CHROME_PATH") {
        let path = PathBuf::from(&p);
        if path.exists() {
            return Ok(path);
        }
        return Err(RenderError::BackendUnavailable(format!(
            "CHROME_PATH is set to '{p}' but that path does not exist"
        )));
    }

    // 2. Well-known names on $PATH.
    let candidates = [
        "chromium",
        "chromium-browser",
        "google-chrome-stable",
        "google-chrome",
    ];
    for name in &candidates {
        if let Ok(output) = Command::new("which").arg(name).output() {
            if output.status.success() {
                let path_str = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if !path_str.is_empty() {
                    return Ok(PathBuf::from(path_str));
                }
            }
        }
    }

    // 3. macOS application bundles.
    #[cfg(target_os = "macos")]
    {
        let mac_paths = [
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
        ];
        for p in &mac_paths {
            let path = PathBuf::from(p);
            if path.exists() {
                return Ok(path);
            }
        }
    }

    // 3. Windows installations, for the machine or for the user.
    #[cfg(target_os = "windows")]
    for root in ["ProgramFiles", "ProgramFiles(x86)", "LocalAppData"] {
        if let Some(root) = std::env::var_os(root) {
            let path = PathBuf::from(root).join(r"Google\Chrome\Application\chrome.exe");
            if path.exists() {
                return Ok(path);
            }
        }
    }

    Err(RenderError::BackendUnavailable(
        "could not find Chrome or Chromium; install it or set CHROME_PATH".into(),
    ))
}

// ---------------------------------------------------------------------------
// ChromeRenderer – pictures (PNG) via the DevTools protocol
// ---------------------------------------------------------------------------

/// A [`Renderer`] implementation that takes PNG pictures with headless Chrome.
pub struct ChromeRenderer {
    /// Whether the page may run JavaScript.
    pub enable_javascript: bool,
    /// Scripts to run in the page once it has loaded.
    pub run_scripts: Vec<String>,
    /// Wait until `window.status` is this string.
    pub window_status: Option<String>,
    /// Milliseconds to wait after the page has loaded and all that.
    pub js_delay: u32,
    /// Whether to disable the GPU sandbox (needed in some container envs).
    pub no_sandbox: bool,
    /// Width of a picture in CSS pixels.
    pub viewport_width: i32,
    /// Height of a picture in CSS pixels; 0 takes the whole page.
    pub viewport_height: i32,
    /// Widen a picture when the page does not fit in `viewport_width`.
    pub smart_width: bool,
    /// The local files that the page may use.
    pub files: FileAccess,
    /// What goes along with its requests.
    pub requests: PageRequests,
    /// How the page looks.
    pub appearance: Appearance,
}

impl ChromeRenderer {
    pub fn new() -> Self {
        Self {
            enable_javascript: true,
            run_scripts: Vec::new(),
            window_status: None,
            js_delay: 200,
            no_sandbox: false,
            viewport_width: 1024,
            viewport_height: 0,
            smart_width: true,
            files: FileAccess::default(),
            requests: PageRequests::default(),
            appearance: Appearance::default(),
        }
    }
}

impl Default for ChromeRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl Renderer for ChromeRenderer {
    fn render(&self, input: &HtmlInput) -> Result<RenderedPage, RenderError> {
        let mut width = self.viewport_width.max(1);
        let mut height = self.viewport_height;
        let is_whole_page = height <= 0;
        if is_whole_page {
            // Low at first, as the original does it: a page is not lower than
            // its view.
            height = 10;
        }
        let requests = self.requests.for_page(input)?;
        let mut page = ChromePage::open(
            &find_chrome()?,
            self.no_sandbox,
            self.enable_javascript,
            &self.appearance,
            &requests,
            || self.files.guard(input),
        )?;
        page.set_view(width, height)?;
        page.load(
            &input.to_url_string(),
            &AfterLoad::new(
                self.enable_javascript,
                &self.run_scripts,
                &self.window_status,
                self.js_delay,
            ),
        )?;
        if self.smart_width {
            let page_width = page.size()?.0;
            if page_width > width {
                width = page_width;
                page.set_view(width, height)?;
            }
        }
        if is_whole_page {
            height = page.size()?.1;
            page.set_view(width, height)?;
            if page.size()?.1 > height {
                page.set_view(width, SCREEN_HEIGHT)?;
                height = page.size()?.1;
            }
        }
        Ok(RenderedPage {
            bytes: page.take_picture(width, height)?,
            mime_type: "image/png".into(),
            warnings: page.warnings(),
            load_error: page.load_error(),
            missing_parts: page.missing_parts(),
        })
    }
}

// ---------------------------------------------------------------------------
// chrome_print_to_pdf – PDF output via the DevTools protocol
// ---------------------------------------------------------------------------

/// How [`chrome_print_to_pdf`] prints.
pub struct ChromePdfOptions {
    /// The paper and its margins.
    pub geometry: PageGeometry,
    /// How large the page is on it.
    pub scale: PrintScale,
    /// The local files that the page may use.
    pub files: FileAccess,
    /// What goes along with its requests.
    pub requests: PageRequests,
    /// How the page looks.
    pub appearance: Appearance,
    /// Whether the page may run JavaScript.
    pub enable_javascript: bool,
    /// Scripts to run in the page once it has loaded.
    pub run_scripts: Vec<String>,
    /// Wait until `window.status` is this string.
    pub window_status: Option<String>,
    /// Milliseconds to wait after the page has loaded and all that.
    pub js_delay: u32,
    /// Disable the GPU sandbox (for container environments).
    pub no_sandbox: bool,
    /// Whether to generate a tagged (accessible) PDF.
    pub generate_tagged_pdf: bool,
    /// Use the page's print styles instead of its screen styles.
    pub print_media_type: bool,
    /// Find the headings: see [`PageFacts::headings`].
    pub find_headings: bool,
    /// Find what has these names: see [`PageFacts::names`].
    pub find_names: BTreeSet<String>,
}

impl Default for ChromePdfOptions {
    fn default() -> Self {
        Self {
            geometry: PageGeometry::default(),
            scale: PrintScale::default(),
            files: FileAccess::default(),
            requests: PageRequests::default(),
            appearance: Appearance::default(),
            enable_javascript: true,
            run_scripts: Vec::new(),
            window_status: None,
            js_delay: 200,
            no_sandbox: false,
            generate_tagged_pdf: false,
            print_media_type: false,
            find_headings: false,
            find_names: BTreeSet::new(),
        }
    }
}

/// The scales that `Page.printToPDF` takes.
const CHROME_SCALES: (f64, f64) = (0.1, 2.0);

/// Print an HTML page to PDF with Chrome.
pub fn chrome_print_to_pdf(
    input: &HtmlInput,
    opts: &ChromePdfOptions,
) -> Result<PrintedPage, RenderError> {
    the_only_page(chrome_print_all_to_pdf(
        std::slice::from_ref(input),
        opts,
        true,
    )?)
}

/// Print several pages, each to a PDF of its own: see [`PrintedPages`].
///
/// They share one Chrome, and with it what servers store there, such as cookies.
pub fn chrome_print_all_to_pdf(
    inputs: &[HtmlInput],
    opts: &ChromePdfOptions,
    stop_at_error: bool,
) -> Result<PrintedPages, RenderError> {
    let requests = inputs.iter().map(|input| opts.requests.for_page(input));
    let requests = requests.collect::<Result<Vec<_>, _>>()?;
    let (Some(first_input), Some(first_requests)) = (inputs.first(), requests.first()) else {
        return Ok(PrintedPages::new());
    };
    let first = ChromePage::open(
        &find_chrome()?,
        opts.no_sandbox,
        opts.enable_javascript,
        &opts.appearance,
        first_requests,
        || opts.files.guard(first_input),
    )?;
    let open = first.opener();
    let first = Mutex::new(Some(first));

    // Each thread prints one page after another.
    let next = AtomicUsize::new(0);
    let stops = AtomicBool::new(false);
    let printed: Vec<_> = inputs.iter().map(|_| OnceLock::new()).collect();
    let work = || {
        while !stops.load(Ordering::Relaxed) {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(input) = inputs.get(index) else {
                break;
            };
            let page = if index == 0 {
                let mut first = first.lock().unwrap_or_else(PoisonError::into_inner);
                first.take().map(Ok)
            } else {
                None
            };
            let page = page.unwrap_or_else(|| open(&requests[index], opts.files.guard(input)));
            let result = page.and_then(|page| print_page(page, input, opts));
            let is_last = match &result {
                Ok(_) => false,
                Err(RenderError::LoadFailed(_)) => stop_at_error,
                Err(_) => true,
            };
            if is_last {
                stops.store(true, Ordering::Relaxed);
            }
            let _ = printed[index].set(result);
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..inputs.len().min(OPEN_PAGES) {
            scope.spawn(work);
        }
        work();
    });

    // They were begun in this order, so none is missing before the error that ended it.
    let mut pages = PrintedPages::new();
    for page in printed.into_iter().filter_map(OnceLock::into_inner) {
        let page = match page {
            Ok(page) => Ok(page),
            Err(RenderError::LoadFailed(error)) => Err(error),
            Err(error) => return Err(error),
        };
        let has_failed = page.is_err();
        pages.push(page);
        if has_failed && stop_at_error {
            break;
        }
    }
    Ok(pages)
}

/// Print a page that is open and empty so far.
fn print_page(
    mut page: ChromePage,
    input: &HtmlInput,
    opts: &ChromePdfOptions,
) -> Result<PrintedPage, RenderError> {
    // Before it loads, because its scripts can ask.
    page.set_media_type(if opts.print_media_type {
        "print"
    } else {
        "screen"
    })?;
    let (width, height) = opts.scale.view(&opts.geometry);
    page.set_view(width, height)?;
    page.load(
        &input.to_url_string(),
        &AfterLoad::new(
            opts.enable_javascript,
            &opts.run_scripts,
            &opts.window_status,
            opts.js_delay,
        ),
    )?;

    let facts = page.evaluate(&page_facts_script(
        Marks::Links,
        opts.appearance.print_backgrounds,
        opts.find_headings,
        &opts.find_names,
    ))?;
    let facts = PageFacts::read(
        facts.as_str().unwrap_or_default(),
        &opts.scale,
        &opts.geometry,
    );
    let page_width = f64::from(page.size()?.0);
    let scale = opts
        .scale
        .paper(&opts.geometry, EngineScale::CHROMIUM)
        .for_width(page_width);
    // Chrome scales the page itself, within limits.
    let chrome_scale = scale.clamp(CHROME_SCALES.0, CHROME_SCALES.1);
    let scale = scale / chrome_scale;
    let paper = opts.geometry.before_scaling(scale);

    // Without this Chrome lets the page's own @page rules win: their margins, and
    // their orientation even though `preferCSSPageSize` is off.
    page.add_style(&paper.css())?;
    let inches = |mm: f64| mm / 25.4;
    let pdf = page.print(json!({
        "scale": chrome_scale,
        "paperWidth": inches(paper.page_width_mm),
        "paperHeight": inches(paper.page_height_mm),
        "marginTop": inches(paper.margin_top_mm),
        "marginBottom": inches(paper.margin_bottom_mm),
        "marginLeft": inches(paper.margin_left_mm),
        "marginRight": inches(paper.margin_right_mm),
        "printBackground": opts.appearance.print_backgrounds,
        "generateTaggedPDF": opts.generate_tagged_pdf,
    }))?;
    Ok(PrintedPage::new(pdf, scale, facts, [])
        .with_warnings(page.warnings())
        .with_load_error(page.load_error())
        .with_missing_parts(page.missing_parts()))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_chrome_returns_error_when_not_installed() {
        // When CHROME_PATH is set to a non-existent path, we get an error.
        std::env::set_var("CHROME_PATH", "/nonexistent/chrome-test-binary");
        let result = find_chrome();
        std::env::remove_var("CHROME_PATH");
        assert!(result.is_err());
    }
}
