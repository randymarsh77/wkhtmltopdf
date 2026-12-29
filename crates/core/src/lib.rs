//! Rendering engine abstraction for wkhtmltopdf.
//!
//! This crate defines the `Converter` trait and shared conversion types that
//! both the `pdf` and `image` output crates implement.  It also provides the
//! [`renderer`] module, which contains the [`renderer::Renderer`] trait and
//! the [`renderer::HeadlessRenderer`] implementation.

pub mod chrome;
pub mod renderer;
pub mod webkit;
pub use chrome::{chrome_print_to_pdf, ChromePdfOptions, ChromeRenderer};
pub use renderer::{
    HeadlessRenderer, HtmlInput, PageGeometry, RenderError, RenderedPage, Renderer,
};
pub use webkit::{webkit_print_to_pdf, WebkitPdfOptions, WebkitRenderer};

#[cfg(feature = "qt-webkit")]
pub(crate) mod qt_webkit;

use thiserror::Error;

/// Errors that can occur during a conversion.
#[derive(Debug, Error)]
pub enum ConvertError {
    #[error("rendering failed: {0}")]
    Render(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// Progress information emitted during a conversion.
#[derive(Debug, Clone)]
pub struct Progress {
    pub phase: usize,
    pub phase_count: usize,
    pub description: String,
    pub percent: u8,
}

/// The messages for command line options that have no effect.
pub fn ignored_option_warnings(options: Vec<&str>) -> Vec<String> {
    options
        .iter()
        .map(|option| format!("{option} has no effect with this backend"))
        .collect()
}

/// Trait implemented by all converters (PDF, image, …).
pub trait Converter {
    /// Run the conversion and return the raw output bytes.
    fn convert(&self) -> Result<Vec<u8>, ConvertError>;

    /// What the settings ask for and the chosen backend does not do, as
    /// messages for the user.  Only the Qt backend reports this so far.
    fn warnings(&self) -> Vec<String> {
        Vec::new()
    }
}
