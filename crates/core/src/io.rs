//! Where pages come from and documents go to.  As in the original, `-` is
//! stdin for a page and stdout for a document.

use std::io::{self, Write};

use tempfile::TempPath;

use crate::renderer::HtmlInput;

/// A page to convert: a URL, the path of a file, or `-` for stdin.
///
/// The engines load URLs and files only.  A page from stdin is therefore in a
/// temporary file, which is deleted when this is dropped.
pub struct PageSource {
    input: HtmlInput,
    _from_stdin: Option<TempPath>,
}

impl PageSource {
    /// Find out what `source` means.  This reads stdin to its end for `-`.
    pub fn open(source: &str) -> io::Result<Self> {
        if source == "-" {
            return Self::copy_of(&mut io::stdin().lock());
        }
        let input = if source.starts_with("http://") || source.starts_with("https://") {
            HtmlInput::Url(source.to_owned())
        } else {
            HtmlInput::File(source.into())
        };
        Ok(Self {
            input,
            _from_stdin: None,
        })
    }

    fn copy_of(page: &mut impl io::Read) -> io::Result<Self> {
        let path = temporary_page(page)?;
        Ok(Self {
            input: HtmlInput::File(path.to_path_buf()),
            _from_stdin: Some(path),
        })
    }

    /// What the engine has to load.
    pub fn input(&self) -> &HtmlInput {
        &self.input
    }
}

/// Put a page in a temporary file, which is deleted when the result is dropped.
pub fn temporary_page(page: &mut impl io::Read) -> io::Result<TempPath> {
    let mut file = tempfile::Builder::new()
        .prefix("wktemp-")
        .suffix(".html")
        .tempfile()?;
    io::copy(page, &mut file)?;
    Ok(file.into_temp_path())
}

/// Write a document to a file, or to stdout when `output` is `-`.
pub fn write_document(output: &str, document: &[u8]) -> io::Result<()> {
    if output == "-" {
        let mut stdout = io::stdout().lock();
        stdout.write_all(document)?;
        stdout.flush()
    } else {
        std::fs::write(output, document)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_and_paths_are_told_apart() {
        let open = |source| PageSource::open(source).expect("a page").input;
        assert!(matches!(open("http://example.com"), HtmlInput::Url(_)));
        assert!(matches!(open("https://example.com"), HtmlInput::Url(_)));
        assert!(matches!(open("/tmp/page.html"), HtmlInput::File(_)));
    }

    #[test]
    fn a_copy_is_deleted_after_use() {
        let page = PageSource::copy_of(&mut "<p>Hello".as_bytes()).expect("a copy");
        let HtmlInput::File(path) = page.input().clone() else {
            panic!("not a file: {:?}", page.input());
        };
        assert_eq!(path.extension(), Some("html".as_ref()));
        assert_eq!(std::fs::read(&path).expect("read it"), b"<p>Hello");
        drop(page);
        assert!(!path.exists());
    }
}
