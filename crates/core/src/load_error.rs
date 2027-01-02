//! Pages that do not load, or that a server answers with an error.
//!
//! `--load-error-handling` is about the first: see [`LoadErrors::handle`].  The others
//! are converted whatever it says, because the server sent something to show, such as
//! "Page not found".  As in the original, the conversion then is not a success, although
//! there is a document.

use std::fmt;
use std::sync::{Mutex, PoisonError};

use ureq::http::StatusCode;
use wkhtmltopdf_settings::{LoadErrorHandling, LoadPage};

use crate::{ConvertError, PageWarnings};

/// What an empty page is made of: see [`LoadErrors::handle`].  WebKitGTK prints none
/// that has no height.
pub const EMPTY_PAGE: &str =
    "<!DOCTYPE html><body style='margin: 0'><div style='height: 1px'></div>";

/// A page that did not load, or that a server answered with an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadError {
    pub url: String,
    /// What the server answered, 400 or more, if it did.
    pub status: Option<u16>,
    /// What else there is to say about it, or nothing.
    pub message: String,
}

impl LoadError {
    /// An answer of a server, if it is an error.
    pub(crate) fn of_answer(url: &str, status: i64) -> Option<Self> {
        let status = u16::try_from(status).ok().filter(|status| *status >= 400)?;
        Some(Self {
            url: url.into(),
            status: Some(status),
            message: String::new(),
        })
    }

    /// The number and the name that Qt has for it.  Scripts look for the name on
    /// stderr, and programs that use the C library for the number.
    fn in_qt(&self) -> (i32, &'static str) {
        match self.status {
            // Whatever the engine says is wrong with a local file.
            None if self.url.starts_with("file:") => (203, "ContentNotFoundError"),
            None => (99, "UnknownNetworkError"),
            Some(401) => (204, "AuthenticationRequiredError"),
            Some(403 | 405) => (202, "ContentOperationNotPermittedError"),
            Some(404) => (203, "ContentNotFoundError"),
            Some(407) => (105, "ProxyAuthenticationRequiredError"),
            Some(418) => (302, "ProtocolInvalidOperationError"),
            Some(..=500) => (299, "UnknownContentError"),
            Some(_) => (301, "ProtocolUnknownError"),
        }
    }

    /// What `wkhtmltopdf_http_error_code` gives for it.
    pub fn code(&self) -> i32 {
        self.in_qt().0 + 1000
    }

    /// The last line on stderr.
    pub fn exit_message(&self) -> String {
        let (_, name) = self.in_qt();
        format!("Exit with code 1 due to network error: {name}")
    }
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "Failed to load {}", self.url)?;
        if let Some(status) = self.status {
            let (number, _) = self.in_qt();
            write!(
                f,
                ", with network status code {number} and http status code {status}"
            )?;
            let status = StatusCode::from_u16(status).ok();
            if let Some(reason) = status.and_then(|status| status.canonical_reason()) {
                write!(f, " - server replied: {reason}")?;
            }
        }
        if !self.message.is_empty() {
            write!(f, ": {}", self.message)?;
        }
        Ok(())
    }
}

/// Collects what [`Converter::load_errors`](crate::Converter::load_errors) returns.
#[derive(Debug, Default)]
pub struct LoadErrors(Mutex<Vec<LoadError>>);

impl LoadErrors {
    pub fn clear(&self) {
        self.with(Vec::clear);
    }

    /// A page can be loaded more than once, and is then there once.
    pub fn add(&self, error: &LoadError) {
        self.with(|list| {
            if !list.contains(error) {
                list.push(error.clone());
            }
        });
    }

    /// Do what `--load-error-handling` says about a page that did not load: end the
    /// conversion, or go on with an empty page or, if this gives `false`, without one.
    pub fn handle(
        &self,
        error: &LoadError,
        handling: LoadErrorHandling,
        warnings: &PageWarnings,
    ) -> Result<bool, ConvertError> {
        self.add(error);
        let (is_shown, what) = match handling {
            LoadErrorHandling::Abort => return Err(ConvertError::Load(error.clone())),
            LoadErrorHandling::Skip => (false, "skipped"),
            LoadErrorHandling::Ignore => (true, "ignored"),
        };
        warnings.add_new(&[format!("Failed loading page {} ({what})", error.url)]);
        Ok(is_shown)
    }

    pub fn to_vec(&self) -> Vec<LoadError> {
        self.with(|list| list.clone())
    }

    fn with<T>(&self, work: impl FnOnce(&mut Vec<LoadError>) -> T) -> T {
        // A list is whole whatever happened to another thread.
        work(&mut self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// The settings for the empty page in the place of one that did not load.  As in the
/// original, the scripts of the user run in it, and nothing is waited for.
pub fn for_empty_page(load: &LoadPage) -> LoadPage {
    LoadPage {
        run_script: load.run_script.clone(),
        js_delay: 0,
        zoom: load.zoom,
        ..LoadPage::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_have_the_numbers_and_names_of_the_original() {
        // What wkhtmltopdf 0.12.6.1 said about such a page.
        for (status, code, name) in [
            (400, 1299, "UnknownContentError"),
            (401, 1204, "AuthenticationRequiredError"),
            (403, 1202, "ContentOperationNotPermittedError"),
            (404, 1203, "ContentNotFoundError"),
            (405, 1202, "ContentOperationNotPermittedError"),
            (407, 1105, "ProxyAuthenticationRequiredError"),
            (410, 1299, "UnknownContentError"),
            (418, 1302, "ProtocolInvalidOperationError"),
            (500, 1299, "UnknownContentError"),
            (502, 1301, "ProtocolUnknownError"),
            (503, 1301, "ProtocolUnknownError"),
        ] {
            let error = LoadError::of_answer("http://a/", status).expect("an error");
            assert_eq!(error.code(), code, "{status}");
            let expected = format!("Exit with code 1 due to network error: {name}");
            assert_eq!(error.exit_message(), expected, "{status}");
        }
        assert_eq!(LoadError::of_answer("http://a/", 200), None);
        assert_eq!(LoadError::of_answer("file:///a", 0), None);
    }

    #[test]
    fn errors_say_what_happened() {
        let missing = LoadError::of_answer("http://a/", 404).expect("an error");
        assert_eq!(
            missing.to_string(),
            "Failed to load http://a/, with network status code 203 and http status code 404 \
             - server replied: Not Found"
        );
        let gone = LoadError {
            url: "http://a/".into(),
            status: None,
            message: "no such host".into(),
        };
        assert_eq!(gone.to_string(), "Failed to load http://a/: no such host");
    }
}
