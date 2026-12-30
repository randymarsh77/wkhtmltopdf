//! Chrome headless rendering backend.
//!
//! This module provides [`ChromeRenderer`], a [`Renderer`] implementation that
//! uses a locally installed Chrome or Chromium binary in headless mode.
//!
//! It also provides [`chrome_print_to_pdf`], which prints a page to PDF.

use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use serde_json::json;

use crate::devtools::ChromePage;
use crate::renderer::{HtmlInput, RenderError, RenderedPage, Renderer, SCREEN_HEIGHT};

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
    /// Milliseconds to wait after the page has loaded.
    pub js_delay: u32,
    /// Whether to disable the GPU sandbox (needed in some container envs).
    pub no_sandbox: bool,
    /// Width of a picture in CSS pixels.
    pub viewport_width: i32,
    /// Height of a picture in CSS pixels; 0 takes the whole page.
    pub viewport_height: i32,
    /// Widen a picture when the page does not fit in `viewport_width`.
    pub smart_width: bool,
}

impl ChromeRenderer {
    pub fn new() -> Self {
        Self {
            js_delay: 200,
            no_sandbox: false,
            viewport_width: 1024,
            viewport_height: 0,
            smart_width: true,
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
        let mut page = ChromePage::open(&find_chrome()?, self.no_sandbox)?;
        page.set_view(width, height)?;
        page.load(
            &input.to_url_string(),
            Duration::from_millis(self.js_delay.into()),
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
        })
    }
}

// ---------------------------------------------------------------------------
// chrome_print_to_pdf – PDF output via the DevTools protocol
// ---------------------------------------------------------------------------

/// How [`chrome_print_to_pdf`] prints.
pub struct ChromePdfOptions {
    /// Page width/height in inches (Chrome uses inches for print dimensions).
    pub page_width_inches: f64,
    pub page_height_inches: f64,
    /// Margins in inches.
    pub margin_top_inches: f64,
    pub margin_bottom_inches: f64,
    pub margin_left_inches: f64,
    pub margin_right_inches: f64,
    /// Whether to print background graphics.
    pub print_background: bool,
    /// Milliseconds to wait after the page has loaded.
    pub js_delay: u32,
    /// Disable the GPU sandbox (for container environments).
    pub no_sandbox: bool,
    /// Whether to generate a tagged (accessible) PDF.
    pub generate_tagged_pdf: bool,
    /// Use the page's print styles instead of its screen styles.
    pub print_media_type: bool,
}

impl Default for ChromePdfOptions {
    fn default() -> Self {
        // A4 in inches: 8.27 × 11.69
        Self {
            page_width_inches: 8.27,
            page_height_inches: 11.69,
            margin_top_inches: 0.39, // ~10mm
            margin_bottom_inches: 0.39,
            margin_left_inches: 0.39,
            margin_right_inches: 0.39,
            print_background: true,
            js_delay: 200,
            no_sandbox: false,
            generate_tagged_pdf: false,
            print_media_type: false,
        }
    }
}

/// Print an HTML page to PDF with Chrome.
pub fn chrome_print_to_pdf(
    input: &HtmlInput,
    opts: &ChromePdfOptions,
) -> Result<Vec<u8>, RenderError> {
    let mut page = ChromePage::open(&find_chrome()?, opts.no_sandbox)?;
    // Before it loads, because its scripts can ask.
    page.set_media_type(if opts.print_media_type {
        "print"
    } else {
        "screen"
    })?;
    page.load(
        &input.to_url_string(),
        Duration::from_millis(opts.js_delay.into()),
    )?;
    // Without this Chrome lets the page's own @page rules win: their margins, and
    // their orientation even though `preferCSSPageSize` is off.
    page.add_style(&format!(
        "@page {{ size: {}in {}in !important; margin: {}in {}in {}in {}in !important }}",
        opts.page_width_inches,
        opts.page_height_inches,
        opts.margin_top_inches,
        opts.margin_right_inches,
        opts.margin_bottom_inches,
        opts.margin_left_inches,
    ))?;
    page.print(json!({
        "paperWidth": opts.page_width_inches,
        "paperHeight": opts.page_height_inches,
        "marginTop": opts.margin_top_inches,
        "marginBottom": opts.margin_bottom_inches,
        "marginLeft": opts.margin_left_inches,
        "marginRight": opts.margin_right_inches,
        "printBackground": opts.print_background,
        "generateTaggedPDF": opts.generate_tagged_pdf,
    }))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chrome_pdf_options_default_is_a4() {
        let opts = ChromePdfOptions::default();
        assert!((opts.page_width_inches - 8.27).abs() < 0.01);
        assert!((opts.page_height_inches - 11.69).abs() < 0.01);
    }

    #[test]
    fn find_chrome_returns_error_when_not_installed() {
        // When CHROME_PATH is set to a non-existent path, we get an error.
        std::env::set_var("CHROME_PATH", "/nonexistent/chrome-test-binary");
        let result = find_chrome();
        std::env::remove_var("CHROME_PATH");
        assert!(result.is_err());
    }
}
