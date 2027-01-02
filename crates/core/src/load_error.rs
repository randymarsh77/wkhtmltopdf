//! Pages that do not load, or that a server answers with an error.
//!
//! `--load-error-handling` is about the first: see [`LoadErrors::handle`].  The others
//! are converted whatever it says, because the server sent something to show, such as
//! "Page not found".  As in the original, the conversion then is not a success, although
//! there is a document.
//!
//! The same goes for the parts of a page, such as pictures and frames, except for those
//! that `--load-media-error-handling` is about: see [`LoadErrors::handle_parts`].

use std::fmt;
use std::sync::{Mutex, PoisonError};

use ureq::http::StatusCode;
use wkhtmltopdf_settings::{LoadErrorHandling, LoadPage};

use crate::{ConvertError, PageWarnings};

/// What an empty page is made of: see [`LoadErrors::handle`].  WebKitGTK prints none
/// that has no height.
pub const EMPTY_PAGE: &str =
    "<!DOCTYPE html><body style='margin: 0'><div style='height: 1px'></div>";

/// What files of media are called in the original.
const MEDIA_EXTENSIONS: [&str; 7] = ["css", "js", "svg", "png", "jpg", "jpeg", "gif"];

/// A page, or a part of one, that did not load or that a server answered with an error.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadError {
    pub url: String,
    /// What the server answered, 400 or more, if it did.
    pub status: Option<u16>,
    /// What else there is to say about it, or nothing.
    pub message: String,
    /// It is only an error because of `--load-media-error-handling`.
    pub can_be_ignored: bool,
}

impl LoadError {
    /// An answer of a server, if it is an error.
    pub(crate) fn of_answer(url: &str, status: i64) -> Option<Self> {
        let status = u16::try_from(status).ok().filter(|status| *status >= 400)?;
        Some(Self {
            url: url.into(),
            status: Some(status),
            ..Self::default()
        })
    }

    /// A part of a page that did not load, with a status that can be of no error.
    #[cfg(any(has_webkit, feature = "qt-webkit"))]
    pub(crate) fn of_part(url: &str, status: i64, message: &str) -> Self {
        // That is not what a server is asked for.
        let url = url.split('#').next().unwrap_or_default();
        let error = Self::of_answer(url, status);
        error.unwrap_or_else(|| Self {
            url: url.into(),
            message: message.into(),
            ..Self::default()
        })
    }

    /// Whether it is a picture, a style sheet or a script by the end of its URL, as the
    /// original reads it: `picture?name=a.png` is one, and `jquery.min.js` is not.
    fn is_media(&self) -> bool {
        let url = self.url.split('#').next().unwrap_or_default();
        let name = url.rsplit('/').next().unwrap_or_default();
        let extension = name.split_once('.').map_or("", |(_, extension)| extension);
        let extension = extension.split('?').next().unwrap_or_default();
        let mut known = MEDIA_EXTENSIONS.iter();
        known.any(|known| extension.eq_ignore_ascii_case(known))
    }

    /// Whether anybody can be asked for a URL like this one.
    fn has_known_scheme(&self) -> bool {
        let scheme = self.url.split(':').next().unwrap_or_default();
        ["http", "https", "file", "ftp"].contains(&scheme.to_ascii_lowercase().as_str())
    }

    /// The number and the name that Qt has for it.  Scripts look for the name on
    /// stderr, and programs that use the C library for the number.
    fn in_qt(&self) -> (i32, &'static str) {
        match self.status {
            // Whatever the engine says is wrong with a local file.
            None if self.url.starts_with("file:") => (203, "ContentNotFoundError"),
            // Such as `cid:`, which names a part of an email.
            None if !self.has_known_scheme() => (301, "ProtocolUnknownError"),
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
        if self.can_be_ignored {
            write!(
                f,
                ", with code: {} (sometimes it will work just to ignore this error with \
                 --load-media-error-handling ignore)",
                self.code()
            )?;
        } else if let Some(status) = self.status {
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

/// The script that finds the parts of a page that do not load, in engines that do not
/// say it themselves.  `report` is a function that gets what it finds.
#[cfg(any(all(has_webkit, target_os = "macos"), feature = "qt-webkit"))]
pub(crate) fn missing_parts_script(report: &str) -> String {
    // The function follows a comment.
    format!("(\n{})({report});", include_str!("missing_parts.js"))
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

    /// The same for the parts of a page that did not load, with what
    /// `--load-media-error-handling` says.  The document is without them in any case.
    /// As in the original, the option is for what is called like a file of media, and
    /// any other part is an error.
    pub fn handle_parts(
        &self,
        parts: &[LoadError],
        handling: LoadErrorHandling,
        warnings: &PageWarnings,
    ) {
        for part in parts {
            let what = match handling {
                _ if !part.is_media() => {
                    self.add(part);
                    continue;
                }
                LoadErrorHandling::Abort => {
                    self.add(&LoadError {
                        can_be_ignored: true,
                        ..part.clone()
                    });
                    continue;
                }
                LoadErrorHandling::Skip => "skip",
                LoadErrorHandling::Ignore => "ignore",
            };
            warnings.add_new(&[format!("Failed to load {} ({what})", part.url)]);
        }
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
            message: "no such host".into(),
            ..LoadError::default()
        };
        assert_eq!(gone.to_string(), "Failed to load http://a/: no such host");
    }

    #[test]
    fn parts_are_errors_or_warnings_as_in_the_original() {
        let handle = |urls: &[&str], handling| {
            let (errors, warnings) = (LoadErrors::default(), PageWarnings::default());
            let parts = urls.iter().map(|url| LoadError::of_answer(url, 404));
            let parts: Vec<_> = parts.map(|part| part.expect("an error")).collect();
            errors.handle_parts(&parts, handling, &warnings);
            let errors = errors.to_vec();
            let codes = errors.iter().map(|error| (error.url.clone(), error.code()));
            (codes.collect::<Vec<_>>(), warnings.to_vec(), errors)
        };
        // What wkhtmltopdf 0.12.6 did with them.
        let media = [
            "http://a/a.png",
            "http://a/b.c/A.CSS?v=1.2",
            "file:///a b.js",
        ];
        let (errors, warnings, _) = handle(&media, LoadErrorHandling::Ignore);
        assert_eq!(errors, []);
        let expected = media.map(|url| format!("Failed to load {url} (ignore)"));
        assert_eq!(warnings, expected);
        let (_, warnings, _) = handle(&media[..1], LoadErrorHandling::Skip);
        assert_eq!(warnings, ["Failed to load http://a/a.png (skip)"]);
        let (codes, warnings, errors) = handle(&media[..1], LoadErrorHandling::Abort);
        assert_eq!(codes, [(media[0].to_owned(), 1203)]);
        assert_eq!(warnings, [""; 0]);
        assert_eq!(
            errors[0].to_string(),
            "Failed to load http://a/a.png, with code: 1203 (sometimes it will work just to \
             ignore this error with --load-media-error-handling ignore)"
        );

        let others = [
            "http://a/picture",
            "http://a/lib.min.js",
            "http://a.png/",
            "http://a/x.woff",
        ];
        let (errors, warnings, _) = handle(&others, LoadErrorHandling::Ignore);
        assert_eq!(errors, others.map(|url| (url.to_owned(), 1203)));
        assert_eq!(warnings, [""; 0]);
    }

    #[test]
    fn what_no_server_has_is_an_error_of_its_own() {
        let part = LoadError {
            url: "cid:123".into(),
            ..LoadError::default()
        };
        assert_eq!(part.code(), 1301);
    }
}
