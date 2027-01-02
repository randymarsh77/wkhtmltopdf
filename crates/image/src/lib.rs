//! Image output for wkhtmltopdf.
//!
//! This crate implements the `Converter` trait from `wkhtmltopdf-core` to
//! produce raster images from HTML sources, mirroring the role of
//! `ImageConverter` in the C++ codebase.
//!
//! HTML content is fetched from the [`ImageGlobal`]'s `page` field and
//! rendered to an image via the headless browser backend.  The raw PNG output
//! is then optionally cropped, and re-encoded as PNG, JPEG, BMP or SVG: the
//! requested format, or the one the name of the output file asks for.

use std::io::Cursor;
use std::path::Path;

use image::{DynamicImage, ImageFormat, ImageReader};
use thiserror::Error;
use wkhtmltopdf_core::io::{temporary_page, PageSource};
use wkhtmltopdf_core::load_error::{for_empty_page, EMPTY_PAGE};
use wkhtmltopdf_core::options::{
    followed_page_options, given_options, given_page_options, ignored_option_warnings,
    partly_followed_warnings,
};
use wkhtmltopdf_core::ChromeRenderer;
use wkhtmltopdf_core::{
    Appearance, ConvertError, Converter, FileAccess, HeadlessRenderer, HtmlInput, LoadError,
    LoadErrors, PageRequests, PageWarnings, RenderError, RenderedPage, Renderer, UserStyles,
};
use wkhtmltopdf_settings::{ImageGlobal, LoadPage, RenderBackend};

// ---------------------------------------------------------------------------
// Public error type
// ---------------------------------------------------------------------------

/// Errors specific to image conversion.
#[derive(Debug, Error)]
pub enum ImageError {
    #[error("conversion failed: {0}")]
    Conversion(#[from] ConvertError),
}

// ---------------------------------------------------------------------------
// ImageConverter
// ---------------------------------------------------------------------------

/// Converts an HTML page to a raster image.
pub struct ImageConverter {
    settings: ImageGlobal,
    backend: RenderBackend,
    page_warnings: PageWarnings,
    load_errors: LoadErrors,
    user_styles: UserStyles,
}

impl ImageConverter {
    /// Create a new `ImageConverter` with the given settings.
    pub fn new(settings: ImageGlobal) -> Self {
        Self {
            settings,
            backend: RenderBackend::default(),
            page_warnings: PageWarnings::default(),
            load_errors: LoadErrors::default(),
            user_styles: UserStyles::default(),
        }
    }

    /// Create a new `ImageConverter` that uses the specified rendering backend.
    pub fn with_backend(settings: ImageGlobal, backend: RenderBackend) -> Self {
        Self {
            settings,
            backend,
            page_warnings: PageWarnings::default(),
            load_errors: LoadErrors::default(),
            user_styles: UserStyles::default(),
        }
    }

    /// The engine that takes the picture.  printpdf has none to offer: Qt does
    /// it instead.
    fn engine(&self) -> RenderBackend {
        match self.backend {
            RenderBackend::Printpdf => RenderBackend::Qt,
            backend => backend,
        }
    }

    /// Take a picture of a page.  A height of 0 takes all of it.
    fn render(
        &self,
        input: &HtmlInput,
        load: &LoadPage,
        (width, height): (i32, i32),
    ) -> Result<RenderedPage, RenderError> {
        let web = &self.settings.web;
        let files = FileAccess::from_settings(load);
        let requests = PageRequests::from_settings(load);
        let appearance = Appearance::from_settings(web, load, &self.user_styles);
        self.page_warnings.add_new(&appearance.warnings);
        match self.engine() {
            RenderBackend::Chrome => {
                let mut renderer = ChromeRenderer::new();
                renderer.files = files;
                renderer.requests = requests;
                renderer.appearance = appearance;
                renderer.enable_javascript = web.enable_javascript;
                renderer.run_scripts = load.run_script.clone();
                renderer.window_status = load.window_status.clone();
                renderer.js_delay = load.js_delay;
                renderer.viewport_width = width;
                renderer.viewport_height = height;
                renderer.smart_width = self.settings.smart_width;
                renderer.render(input)
            }
            RenderBackend::Webkit => {
                let mut renderer = wkhtmltopdf_core::WebkitRenderer::new();
                renderer.files = files;
                renderer.requests = requests;
                renderer.appearance = appearance;
                renderer.enable_javascript = web.enable_javascript;
                renderer.run_scripts = load.run_script.clone();
                renderer.window_status = load.window_status.clone();
                renderer.js_delay = load.js_delay;
                renderer.viewport_width = width;
                renderer.viewport_height = height;
                renderer.smart_width = self.settings.smart_width;
                renderer.render(input)
            }
            RenderBackend::Qt | RenderBackend::Printpdf => {
                let mut renderer = HeadlessRenderer::from_settings(web, load)?;
                renderer.appearance = appearance;
                renderer.viewport_width = width;
                renderer.viewport_height = height;
                renderer.smart_width = self.settings.smart_width;
                renderer.render(input)
            }
        }
    }

    /// Return the image settings.
    pub fn settings(&self) -> &ImageGlobal {
        &self.settings
    }
}

// ---------------------------------------------------------------------------
// Converter implementation
// ---------------------------------------------------------------------------

impl Converter for ImageConverter {
    /// Render the HTML page and return the raw image bytes.
    ///
    /// The pipeline is:
    /// 1. Lay the page out at `screen_width` and take a PNG picture of all of
    ///    it, or of `screen_height`, via the headless browser backend.
    /// 2. Decode the PNG and apply crop settings (if any).
    /// 3. Encode to the format of the output file.
    fn convert(&self) -> Result<Vec<u8>, ConvertError> {
        let page_src = self.settings.page.as_deref().ok_or_else(|| {
            ConvertError::Render(
                "no page specified: set ImageGlobal.page to a URL or file path".into(),
            )
        })?;

        self.page_warnings.clear();
        self.load_errors.clear();
        self.user_styles.clear();

        // Render the HTML to a PNG screenshot via the headless browser,
        // passing through the JavaScript settings from the global config.
        let format = OutputFormat::of(&self.settings)?;
        let page = PageSource::open(page_src)?;
        // The original's defaults: this width, and as high as the page is.
        let given = |side: Option<i32>| side.filter(|side| *side > 0);
        let width = given(self.settings.screen_width).unwrap_or(1024);
        let height = given(self.settings.screen_height).unwrap_or(0);
        let load = &self.settings.load_page;
        let rendered = match self.render(page.input(), load, (width, height)) {
            Err(RenderError::LoadFailed(error)) => {
                // There is a picture, whether the page is skipped or ignored.
                let handling = load.load_error_handling;
                self.load_errors
                    .handle(&error, handling, &self.page_warnings)?;
                let file = temporary_page(&mut EMPTY_PAGE.as_bytes())?;
                let input = HtmlInput::File(file.to_path_buf());
                self.render(&input, &for_empty_page(load), (width, height))
            }
            rendered => rendered,
        };
        let rendered = rendered.map_err(|e| ConvertError::Render(e.to_string()))?;
        if let Some(error) = &rendered.load_error {
            self.load_errors.add(error);
        }
        let handling = load.media_load_error_handling;
        self.load_errors
            .handle_parts(&rendered.missing_parts, handling, &self.page_warnings);
        self.page_warnings.add(&rendered.warnings);

        // Decode the PNG bytes returned by the renderer.
        let img = decode_image(&rendered.bytes)?;

        // Apply crop settings when any crop dimension is non-zero.
        let img = apply_crop(img, &self.settings)?;

        encode_image(img, format, self.settings.quality)
    }

    fn warnings(&self) -> Vec<String> {
        let s = &self.settings;
        let mut given = given_page_options(&s.web, &s.load_page);
        given.extend(given_options([
            ("--cookie-jar", s.load_global.cookie_jar.is_some()),
            ("--dpi", s.dpi.is_some()),
            ("--transparent", s.transparent),
            ("--use-xserver", s.use_graphics),
        ]));
        let engine = self.engine();
        let mut warnings = ignored_option_warnings(given, &[followed_page_options(engine)]);
        warnings.extend(partly_followed_warnings(engine, &s.load_page));
        warnings
    }

    fn page_warnings(&self) -> Vec<String> {
        self.page_warnings.to_vec()
    }

    fn load_errors(&self) -> Vec<LoadError> {
        self.load_errors.to_vec()
    }
}

// ---------------------------------------------------------------------------
// Output format
// ---------------------------------------------------------------------------

/// The formats a picture can be written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputFormat {
    Png,
    Jpeg,
    Bmp,
    Svg,
}

impl OutputFormat {
    fn from_name(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "png" => Some(Self::Png),
            "jpg" | "jpeg" => Some(Self::Jpeg),
            "bmp" => Some(Self::Bmp),
            "svg" => Some(Self::Svg),
            _ => None,
        }
    }

    /// The format asked for, or as in the original the one the extension of the
    /// output file names, and JPEG for stdout.
    fn of(settings: &ImageGlobal) -> Result<Self, ConvertError> {
        const KNOWN: &str = "png, jpg, jpeg, bmp or svg";
        let given = |setting: &Option<String>| setting.clone().filter(|s| !s.is_empty());
        if let Some(name) = given(&settings.format) {
            return Self::from_name(&name).ok_or_else(|| {
                ConvertError::Render(format!("unknown image format '{name}': use {KNOWN}"))
            });
        }
        let Some(output) = given(&settings.output) else {
            // Callers of the library that want the bytes.  The original has no
            // format for them and fails.
            return Ok(Self::Png);
        };
        if output == "-" {
            return Ok(Self::Jpeg);
        }
        // Not Path::extension, which finds none in ".png".
        let name = Path::new(&output).file_name().and_then(|n| n.to_str());
        name.and_then(|name| name.rsplit_once('.'))
            .and_then(|(_, extension)| Self::from_name(extension))
            .ok_or_else(|| {
                ConvertError::Render(format!(
                    "no image format for '{output}': end the name with .png, .jpg, .jpeg, \
                     .bmp or .svg, or give the format"
                ))
            })
    }
}

// ---------------------------------------------------------------------------
// Helper functions
// ---------------------------------------------------------------------------

/// Decode raw image bytes into a [`DynamicImage`].
fn decode_image(bytes: &[u8]) -> Result<DynamicImage, ConvertError> {
    let cursor = Cursor::new(bytes);
    let reader = ImageReader::new(cursor)
        .with_guessed_format()
        .map_err(|e| ConvertError::Render(format!("failed to guess image format: {e}")))?;
    reader
        .decode()
        .map_err(|e| ConvertError::Render(format!("failed to decode rendered image: {e}")))
}

/// Crop the image according to `CropSettings` when any dimension is non-zero.
fn apply_crop(img: DynamicImage, settings: &ImageGlobal) -> Result<DynamicImage, ConvertError> {
    let c = &settings.crop;
    if c.left == 0 && c.top == 0 && c.width == 0 && c.height == 0 {
        return Ok(img);
    }

    let src_w = img.width();
    let src_h = img.height();

    let x = c.left.max(0) as u32;
    let y = c.top.max(0) as u32;
    // A crop width/height of 0 means "to the edge of the image".
    let w = if c.width > 0 {
        (c.width as u32).min(src_w.saturating_sub(x))
    } else {
        src_w.saturating_sub(x)
    };
    let h = if c.height > 0 {
        (c.height as u32).min(src_h.saturating_sub(y))
    } else {
        src_h.saturating_sub(y)
    };

    if w == 0 || h == 0 {
        return Err(ConvertError::Render(
            "crop rectangle results in a zero-size image".into(),
        ));
    }

    Ok(img.crop_imm(x, y, w, h))
}

/// Encode the image to the target format and return the raw bytes.
fn encode_image(
    img: DynamicImage,
    format: OutputFormat,
    quality: i32,
) -> Result<Vec<u8>, ConvertError> {
    let mut buf = Vec::new();

    match format {
        OutputFormat::Jpeg => {
            // Clamp quality to the valid JPEG range (1–100).
            let quality = quality.clamp(1, 100) as u8;
            let mut encoder =
                image::codecs::jpeg::JpegEncoder::new_with_quality(Cursor::new(&mut buf), quality);
            encoder
                .encode_image(&img)
                .map_err(|e| ConvertError::Render(format!("JPEG encoding failed: {e}")))?;
        }
        OutputFormat::Bmp => {
            // Not every reader knows a BMP with an alpha channel.
            DynamicImage::from(img.into_rgb8())
                .write_to(&mut Cursor::new(&mut buf), ImageFormat::Bmp)
                .map_err(|e| ConvertError::Render(format!("BMP encoding failed: {e}")))?;
        }
        OutputFormat::Svg => {
            // Embed the raster image as a Base64-encoded PNG inside an SVG
            // wrapper so callers that expect an SVG container receive valid XML.
            let png_bytes = encode_png(&img)?;
            let b64 = base64_encode(&png_bytes);
            let (w, h) = (img.width(), img.height());
            let svg = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="{w}" height="{h}"><image width="{w}" height="{h}" xlink:href="data:image/png;base64,{b64}"/></svg>"#
            );
            buf = svg.into_bytes();
        }
        OutputFormat::Png => buf = encode_png(&img)?,
    }

    Ok(buf)
}

/// Encode a `DynamicImage` as PNG bytes.
fn encode_png(img: &DynamicImage) -> Result<Vec<u8>, ConvertError> {
    let mut buf = Vec::new();
    img.write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
        .map_err(|e| ConvertError::Render(format!("PNG encoding failed: {e}")))?;
    Ok(buf)
}

/// Minimal Base64 encoder (avoids adding an extra crate dependency).
fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use wkhtmltopdf_settings::{CropSettings, ImageGlobal};

    #[test]
    fn image_converter_new_stores_settings() {
        let s = ImageGlobal::default();
        let conv = ImageConverter::new(s.clone());
        assert_eq!(conv.settings().quality, s.quality);
    }

    #[test]
    fn convert_no_page_returns_error() {
        let conv = ImageConverter::new(ImageGlobal::default());
        assert!(conv.convert().is_err());
    }

    #[test]
    fn apply_crop_noop_when_all_zero() {
        let img = DynamicImage::new_rgb8(100, 200);
        let settings = ImageGlobal::default(); // crop all zeros
        let result = apply_crop(img, &settings).unwrap();
        assert_eq!(result.width(), 100);
        assert_eq!(result.height(), 200);
    }

    #[test]
    fn apply_crop_with_dimensions() {
        let img = DynamicImage::new_rgb8(100, 200);
        let settings = ImageGlobal {
            crop: CropSettings {
                left: 10,
                top: 20,
                width: 50,
                height: 80,
            },
            ..Default::default()
        };
        let result = apply_crop(img, &settings).unwrap();
        assert_eq!(result.width(), 50);
        assert_eq!(result.height(), 80);
    }

    #[test]
    fn apply_crop_zero_width_means_to_edge() {
        let img = DynamicImage::new_rgb8(100, 200);
        let settings = ImageGlobal {
            crop: CropSettings {
                left: 10,
                top: 0,
                width: 0,
                height: 100,
            },
            ..Default::default()
        };
        let result = apply_crop(img, &settings).unwrap();
        assert_eq!(result.width(), 90); // 100 - 10
        assert_eq!(result.height(), 100);
    }

    fn format_of(format: Option<&str>, output: Option<&str>) -> Result<OutputFormat, String> {
        let settings = ImageGlobal {
            format: format.map(Into::into),
            output: output.map(Into::into),
            ..Default::default()
        };
        OutputFormat::of(&settings).map_err(|e| e.to_string())
    }

    #[test]
    fn the_output_file_names_the_format() {
        for (output, format) in [
            ("a.png", OutputFormat::Png),
            ("a.jpg", OutputFormat::Jpeg),
            ("a.b/c.png.JPEG", OutputFormat::Jpeg),
            ("a.bmp", OutputFormat::Bmp),
            ("a.svg", OutputFormat::Svg),
            (".svg", OutputFormat::Svg),
            ("-", OutputFormat::Jpeg),
        ] {
            assert_eq!(format_of(None, Some(output)), Ok(format), "{output}");
            assert_eq!(format_of(Some(""), Some(output)), Ok(format), "{output}");
        }
        for output in ["a", "a.", "a.gif", "a.png/b", "png"] {
            let error = format_of(None, Some(output)).unwrap_err();
            assert!(error.contains(&format!("'{output}'")), "{error}");
        }
        assert_eq!(format_of(None, None), Ok(OutputFormat::Png));
    }

    #[test]
    fn the_format_asked_for_wins_over_the_name() {
        for output in [None, Some("-"), Some("a"), Some("a.png")] {
            assert_eq!(format_of(Some("BMP"), output), Ok(OutputFormat::Bmp));
            let error = format_of(Some("gif"), output).unwrap_err();
            assert!(error.contains("'gif'"), "{error}");
        }
    }

    #[test]
    fn pictures_are_encoded() {
        // As WebKitGTK gives them: with an alpha channel.
        let encode = |format| encode_image(DynamicImage::new_rgba8(4, 4), format, 94).unwrap();
        assert!(encode(OutputFormat::Png).starts_with(b"\x89PNG"));
        assert!(encode(OutputFormat::Jpeg).starts_with(b"\xff\xd8"));
        let bmp = encode(OutputFormat::Bmp);
        assert!(bmp.starts_with(b"BM"));
        assert_eq!(bmp[28], 24, "bits per pixel");
        let svg = String::from_utf8(encode(OutputFormat::Svg)).unwrap();
        assert!(svg.contains("<svg"));
        assert!(svg.contains("data:image/png;base64,"));
    }

    #[test]
    fn base64_encode_hello() {
        // "Hello" → "SGVsbG8="
        assert_eq!(base64_encode(b"Hello"), "SGVsbG8=");
    }

    #[test]
    fn image_global_default_dpi_is_none() {
        let s = ImageGlobal::default();
        assert!(s.dpi.is_none());
    }
}
