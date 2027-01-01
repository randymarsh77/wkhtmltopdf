//! How pages look, besides what they say themselves: `--no-background`,
//! `--no-images`, `--minimum-font-size`, `--encoding` and `--user-style-sheet`.

use std::sync::Arc;

use encoding_rs::Encoding;
use wkhtmltopdf_settings::{LoadPage, Web};

use crate::file_access::FileAccess;
use crate::user_style::UserStyles;

/// How a page looks, besides what it says itself.
#[derive(Debug, Clone)]
pub struct Appearance {
    /// Print background colours and pictures.  Pictures of a page always have them,
    /// as in the original.
    pub print_backgrounds: bool,
    /// Load the pictures of the page.
    pub load_images: bool,
    /// In CSS pixels, or the engine's default.
    pub minimum_font_size: Option<i32>,
    /// The encoding of pages that do not say theirs, or the engine's default.  It is
    /// a name that every engine knows.
    pub default_encoding: Option<&'static str>,
    /// A style sheet that is added to the page.  All that it refers to is absolute.
    pub user_style: Option<Arc<str>>,
    /// What could not be done as asked, for the user.
    pub warnings: Vec<String>,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            print_backgrounds: true,
            load_images: true,
            minimum_font_size: None,
            default_encoding: None,
            user_style: None,
            warnings: Vec::new(),
        }
    }
}

impl Appearance {
    /// Follow the settings of a page.  This reads the style sheet of the user.
    pub fn from_settings(web: &Web, load: &LoadPage, styles: &UserStyles) -> Self {
        let mut warnings = Vec::new();
        let is_given = |name: &&str| !name.is_empty();
        let encoding = web.default_encoding.as_deref().filter(is_given);
        let default_encoding = encoding.and_then(|name| {
            let known = known_encoding(name);
            if known.is_none() {
                warnings.push(format!("--encoding: there is no encoding {name:?}"));
            }
            known
        });
        let sheet = web.user_style_sheet.as_deref().filter(is_given);
        let user_style =
            sheet.map(|sheet| styles.read(sheet, load, &FileAccess::from_settings(load)));
        let user_style = user_style.and_then(|(css, more)| {
            warnings.extend(more);
            css
        });
        Self {
            print_backgrounds: web.background,
            load_images: web.load_images,
            minimum_font_size: web.minimum_font_size.filter(|size| *size > 0),
            default_encoding,
            user_style,
            warnings,
        }
    }

    /// The style sheet to add to the page, if there is any.
    pub(crate) fn style_sheet(&self) -> Option<String> {
        let css = self.user_style.as_deref();
        if self.load_images {
            return css.map(String::from);
        }
        Some([NO_IMAGES, css.unwrap_or_default()].concat())
    }

    /// The same for an engine that prints with the media type `print` whatever it is
    /// told.
    #[cfg(any(all(has_webkit, target_os = "linux"), feature = "qt-webkit"))]
    pub(crate) fn style_sheet_to_print(&self, print_media_type: bool) -> Option<String> {
        let css = self.style_sheet()?;
        Some(if print_media_type {
            css
        } else {
            crate::user_style::with_screen_styles(&css)
        })
    }

    /// The script that adds a style sheet to a page, in engines that have no setting for
    /// it.
    pub(crate) fn style_script(css: &str) -> String {
        // The function follows a comment.
        let css = serde_json::Value::from(css);
        format!("(\n{})({css});", include_str!("user_style.js"))
    }
}

/// Hides what engines show of pictures that they may not load.
///
/// That is an icon or a text in the place of a picture, or one that is in a `data:` URL.
/// In the original there is nothing but the room that a picture is given.  Another
/// picture that is not loaded either does just that.
const NO_IMAGES: &str = "img { content: url('about:blank') !important } \
    input[type=image i] { visibility: hidden !important } \
    image { display: none !important }\n";

/// The name of an encoding for browsers.  The original also knows some that have a
/// space in it, such as `ISO 8859-1`.
fn known_encoding(name: &str) -> Option<&'static str> {
    let name = name.trim();
    let encoding = Encoding::for_label(name.as_bytes())
        .or_else(|| Encoding::for_label(name.replace([' ', '_'], "-").as_bytes()));
    encoding.map(Encoding::name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodings_get_the_name_that_browsers_know() {
        for (name, expected) in [
            ("UTF-8", Some("UTF-8")),
            ("utf8", Some("UTF-8")),
            ("latin1", Some("windows-1252")),
            ("ISO 8859-2", Some("ISO-8859-2")),
            ("cp1251", Some("windows-1251")),
            ("Shift_JIS", Some("Shift_JIS")),
            ("nonsense", None),
        ] {
            assert_eq!(known_encoding(name), expected, "{name}");
        }
    }

    #[test]
    fn what_cannot_be_followed_is_a_warning() {
        let web = Web {
            default_encoding: Some("nonsense".into()),
            user_style_sheet: Some("/does/not/exist.css".into()),
            minimum_font_size: Some(-1),
            ..Web::default()
        };
        let appearance =
            Appearance::from_settings(&web, &LoadPage::default(), &UserStyles::default());
        assert_eq!(appearance.default_encoding, None);
        assert_eq!(appearance.minimum_font_size, None);
        assert!(appearance.user_style.is_none());
        let [encoding, sheet] = &appearance.warnings[..] else {
            panic!("{:?}", appearance.warnings);
        };
        assert!(encoding.contains("nonsense"), "{encoding}");
        assert!(sheet.contains("/does/not/exist.css"), "{sheet}");
    }
}
