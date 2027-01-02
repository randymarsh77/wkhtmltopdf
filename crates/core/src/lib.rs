//! Rendering engine abstraction for wkhtmltopdf.
//!
//! This crate defines the `Converter` trait and shared conversion types that
//! both the `pdf` and `image` output crates implement.  It also provides the
//! [`renderer`] module, which contains the [`renderer::Renderer`] trait and
//! the [`renderer::HeadlessRenderer`] implementation.

pub mod appearance;
pub mod chrome;
mod devtools;
pub mod file_access;
pub mod http;
pub mod io;
pub mod load_error;
pub mod options;
pub mod proxy;
pub mod renderer;
pub mod requests;
pub mod scale;
pub mod user_style;
pub mod webkit;
pub use appearance::Appearance;
pub use chrome::{chrome_print_all_to_pdf, chrome_print_to_pdf, ChromePdfOptions, ChromeRenderer};
pub use file_access::FileAccess;
pub use load_error::{LoadError, LoadErrors};
pub use proxy::ProxyServer;
pub use renderer::{
    HeadlessRenderer, HtmlInput, PageFacts, PageGeometry, PrintedPage, PrintedPages, RenderError,
    RenderedPage, Renderer,
};
pub use requests::PageRequests;
pub use scale::PrintScale;
pub use user_style::UserStyles;
pub use webkit::{webkit_print_all_to_pdf, webkit_print_to_pdf, WebkitPdfOptions, WebkitRenderer};

#[cfg(feature = "qt-webkit")]
pub(crate) mod qt_webkit;

use std::sync::{Mutex, PoisonError};

use thiserror::Error;

/// Errors that can occur during a conversion.
#[derive(Debug, Error)]
pub enum ConvertError {
    #[error("rendering failed: {0}")]
    Render(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// In the words of the original, which people look for.
    #[error(
        "Failed loading page {} (sometimes it will work just to ignore this error with \
         --load-error-handling ignore)", .0.url
    )]
    Load(LoadError),
}

/// Progress information emitted during a conversion.
#[derive(Debug, Clone)]
pub struct Progress {
    pub phase: usize,
    pub phase_count: usize,
    pub description: String,
    pub percent: u8,
}

/// Trait implemented by all converters (PDF, image, …).
pub trait Converter {
    /// Run the conversion and return the raw output bytes.
    fn convert(&self) -> Result<Vec<u8>, ConvertError>;

    /// What the settings ask for and the chosen backend does not do, as
    /// messages for the user.
    fn warnings(&self) -> Vec<String> {
        Vec::new()
    }

    /// What the last conversion could not do for a page as it was asked to, or
    /// did not let it do.
    ///
    /// Unlike [`Converter::warnings`], which tells what is known before, these
    /// depend on the pages.
    fn page_warnings(&self) -> Vec<String> {
        Vec::new()
    }

    /// The pages of the last conversion that did not load, or that a server answered
    /// with an error, whether or not there is a document.
    fn load_errors(&self) -> Vec<LoadError> {
        Vec::new()
    }
}

/// Collects what [`Converter::page_warnings`] returns.
#[derive(Debug, Default)]
pub struct PageWarnings(Mutex<Vec<String>>);

impl PageWarnings {
    pub fn clear(&self) {
        self.with(Vec::clear);
    }

    pub fn add(&self, warnings: &[String]) {
        self.with(|list| list.extend_from_slice(warnings));
    }

    /// Add those that are not there yet.
    pub fn add_new(&self, warnings: &[String]) {
        self.with(|list| {
            for warning in warnings {
                if !list.contains(warning) {
                    list.push(warning.clone());
                }
            }
        });
    }

    pub fn to_vec(&self) -> Vec<String> {
        self.with(|list| list.clone())
    }

    fn with<T>(&self, work: impl FnOnce(&mut Vec<String>) -> T) -> T {
        // A list is whole whatever happened to another thread.
        work(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}
