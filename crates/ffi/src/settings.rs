//! The settings by name, as C programs give them: `size.pageSize`,
//! `load.cookies[0]`.
//!
//! The names are those of the original, which has them in
//! `src/lib/reflect.hh`, `reflect.cc`, `pdfsettings.cc` and `imagesettings.cc`.
//! Where the port had a name of its own first, both work.

use std::fmt::Display;
use std::str::FromStr;

use wkhtmltopdf_settings::{
    ColorMode, CropSettings, HeaderFooter, ImageGlobal, LoadErrorHandling, LoadGlobal, LoadPage,
    LogLevel, Margin, Orientation, PageSize, PdfGlobal, PdfObject, PostItem, PrintResolution,
    Proxy, Size, TableOfContent, UnitReal, Web,
};

/// Something that has a value, or values with names of their own.
pub trait Setting {
    /// The value at `path`, which is empty for this one's own.  `None` if there
    /// is no such setting.
    fn get(&self, path: &str) -> Option<String>;

    /// Returns false, and changes nothing, if there is no such setting or the
    /// value cannot be read.
    fn set(&mut self, path: &str, value: &str) -> bool;
}

// ---------------------------------------------------------------------------
// Single values
// ---------------------------------------------------------------------------

/// A value that is one text.
trait Value: Sized {
    fn read(text: &str) -> Option<Self>;
    fn write(&self) -> String;
}

impl<T: Value> Setting for T {
    fn get(&self, path: &str) -> Option<String> {
        path.is_empty().then(|| self.write())
    }

    fn set(&mut self, path: &str, value: &str) -> bool {
        match T::read(value) {
            Some(value) if path.is_empty() => {
                *self = value;
                true
            }
            _ => false,
        }
    }
}

macro_rules! values {
    ($($type:ty),*) => {
        $(impl Value for $type {
            fn read(text: &str) -> Option<Self> {
                text.trim().parse().ok()
            }

            fn write(&self) -> String {
                self.to_string()
            }
        })*
    };
}

values!(i32, u32, f32, f64);
values!(ColorMode, LoadErrorHandling, LogLevel, Orientation);
values!(PageSize, PrintResolution, Proxy, UnitReal);

impl Value for bool {
    /// As in the original, nothing but these two: not `1`, and not `True`.
    fn read(text: &str) -> Option<Self> {
        text.parse().ok()
    }

    fn write(&self) -> String {
        self.to_string()
    }
}

impl Value for String {
    fn read(text: &str) -> Option<Self> {
        Some(text.into())
    }

    fn write(&self) -> String {
        self.clone()
    }
}

/// Empty is the same as none.
impl Value for Option<String> {
    fn read(text: &str) -> Option<Self> {
        Some((!text.is_empty()).then(|| text.into()))
    }

    fn write(&self) -> String {
        self.clone().unwrap_or_default()
    }
}

impl Value for Option<UnitReal> {
    fn read(text: &str) -> Option<Self> {
        UnitReal::read(text).map(Some)
    }

    fn write(&self) -> String {
        self.as_ref().map(Value::write).unwrap_or_default()
    }
}

/// A name and what belongs to it, on two lines.
impl Value for (String, String) {
    fn read(text: &str) -> Option<Self> {
        let (name, value) = text.split_once('\n')?;
        (!value.contains('\n')).then(|| (name.into(), value.into()))
    }

    fn write(&self) -> String {
        format!("{}\n{}", self.0, self.1)
    }
}

// ---------------------------------------------------------------------------
// Values in another form
// ---------------------------------------------------------------------------

/// Reads and writes a field in a form that its type alone does not tell.
trait Form<T> {
    fn get(&self, field: &T, path: &str) -> Option<String>;
    fn set(&self, field: &mut T, path: &str, value: &str) -> bool;
}

/// What the original has where the field is `None`, its default.
struct Unset<T>(T);

impl<T: Copy + PartialEq + Display + FromStr> Form<Option<T>> for Unset<T> {
    fn get(&self, field: &Option<T>, path: &str) -> Option<String> {
        path.is_empty().then(|| field.unwrap_or(self.0).to_string())
    }

    fn set(&self, field: &mut Option<T>, path: &str, value: &str) -> bool {
        match value.trim().parse() {
            Ok(value) if path.is_empty() => {
                *field = Some(value).filter(|value| *value != self.0);
                true
            }
            _ => false,
        }
    }
}

/// The older `quiet`, which is another way to set the log level.
struct Quiet;

impl Form<LogLevel> for Quiet {
    fn get(&self, field: &LogLevel, path: &str) -> Option<String> {
        (*field == LogLevel::None).get(path)
    }

    fn set(&self, field: &mut LogLevel, path: &str, value: &str) -> bool {
        let mut quiet = false;
        let is_read = quiet.set(path, value);
        if is_read {
            *field = if quiet {
                LogLevel::None
            } else {
                LogLevel::Info
            };
        }
        is_read
    }
}

// ---------------------------------------------------------------------------
// Lists
// ---------------------------------------------------------------------------

/// The place and the rest of `[2].name`, `first.name` or `last.name`.
fn place(path: &str, len: usize) -> Option<(usize, &str)> {
    let (index, rest) = if let Some(path) = path.strip_prefix('[') {
        let (index, rest) = path.split_once(']')?;
        (index.parse().ok()?, rest)
    } else {
        let (name, _) = split(path);
        let index = match name {
            "first" => 0,
            "last" => len.checked_sub(1)?,
            _ => return None,
        };
        (index, &path[name.len()..])
    };
    (index < len).then(|| (index, rest.strip_prefix('.').unwrap_or(rest)))
}

/// Setting `append` or `prepend` adds an element that has no value yet, whatever
/// it is set to.  `[0]`, `first` or `last` then gives it one.
impl<T: Setting + Default> Setting for Vec<T> {
    fn get(&self, path: &str) -> Option<String> {
        if matches!(path, "size" | "length" | "count") {
            return Some(self.len().to_string());
        }
        let (index, rest) = place(path, self.len())?;
        self[index].get(rest)
    }

    fn set(&mut self, path: &str, value: &str) -> bool {
        match path {
            "clear" => self.clear(),
            "append" => self.push(T::default()),
            "prepend" => self.insert(0, T::default()),
            "delete" => match value.trim().parse() {
                Ok(index) if index < self.len() => {
                    self.remove(index);
                }
                _ => return false,
            },
            _ => {
                return match place(path, self.len()) {
                    Some((index, rest)) => self[index].set(rest, value),
                    None => false,
                }
            }
        }
        true
    }
}

// ---------------------------------------------------------------------------
// Groups
// ---------------------------------------------------------------------------

/// The first name of a path, and what comes after it.
fn split(path: &str) -> (&str, &str) {
    let end = path.find(['.', '[']).unwrap_or(path.len());
    let rest = &path[end..];
    (&path[..end], rest.strip_prefix('.').unwrap_or(rest))
}

/// Name the fields of a type.  `as` gives the form of the text, where the type
/// of the field does not.
macro_rules! group {
    ($type:ty { $($($name:literal)|+ => $field:ident $(as $form:expr)?),* $(,)? }) => {
        impl Setting for $type {
            fn get(&self, path: &str) -> Option<String> {
                let (name, rest) = split(path);
                match name {
                    $($($name)|+ => group!(get self.$field, rest $(, $form)?),)*
                    _ => None,
                }
            }

            fn set(&mut self, path: &str, value: &str) -> bool {
                let (name, rest) = split(path);
                match name {
                    $($($name)|+ => group!(set self.$field, rest, value $(, $form)?),)*
                    _ => false,
                }
            }
        }
    };
    (get $field:expr, $rest:ident) => { $field.get($rest) };
    (get $field:expr, $rest:ident, $form:expr) => { $form.get(&$field, $rest) };
    (set $field:expr, $rest:ident, $value:ident) => { $field.set($rest, $value) };
    (set $field:expr, $rest:ident, $value:ident, $form:expr) => {
        $form.set(&mut $field, $rest, $value)
    };
}

group!(PdfGlobal {
    "size" => size,
    "quiet" => log_level as Quiet,
    "logLevel" => log_level,
    "useGraphics" => use_graphics,
    "resolveRelativeLinks" => resolve_relative_links,
    "orientation" => orientation,
    "colorMode" => color_mode,
    "resolution" => resolution,
    "dpi" => dpi as Unset(96),
    "pageOffset" => page_offset,
    "copies" => copies,
    "collate" => collate,
    "outline" => outline,
    "outlineDepth" => outline_depth,
    "dumpOutline" => dump_outline,
    "out" => output,
    "documentTitle" | "title" => document_title,
    "author" => author,
    "subject" => subject,
    "useCompression" => use_compression,
    "margin" => margin,
    "imageDPI" => image_dpi,
    "imageQuality" => image_quality,
    "load" => load,
    "viewportSize" => viewport_size,
});

group!(Size {
    "pageSize" => page_size,
    "height" => height,
    "width" => width,
});

group!(Margin {
    "top" => top,
    "right" => right,
    "bottom" => bottom,
    "left" => left,
});

group!(PdfObject {
    "toc" => toc,
    "page" => page,
    "header" => header,
    "footer" => footer,
    "useExternalLinks" => use_external_links,
    "useLocalLinks" => use_local_links,
    "replacements" => replacements,
    "produceForms" => produce_forms,
    "load" => load,
    "web" => web,
    "includeInOutline" => include_in_outline,
    "pagesCount" => pages_count,
    "isTableOfContent" => is_table_of_content,
    "tocXsl" => toc_xsl,
});

group!(TableOfContent {
    "useDottedLines" => use_dotted_lines,
    "captionText" => caption_text,
    "forwardLinks" => forward_links,
    "backLinks" => back_links,
    "indentation" => indentation,
    "fontScale" => font_scale,
    "depth" => depth,
});

group!(HeaderFooter {
    "fontSize" => font_size,
    "fontName" => font_name,
    "left" => left,
    "right" => right,
    "center" => center,
    "line" => line,
    "htmlUrl" => html_url,
    "spacing" => spacing,
});

group!(ImageGlobal {
    "crop" => crop,
    "screenWidth" => screen_width as Unset(1024),
    "screenHeight" => screen_height as Unset(0),
    "quiet" => log_level as Quiet,
    "logLevel" => log_level,
    "transparent" => transparent,
    "useGraphics" => use_graphics,
    "in" => page,
    "out" => output,
    "fmt" => format,
    "quality" => quality,
    "dpi" => dpi as Unset(96),
    "loadGlobal" => load_global,
    "loadPage" | "load" => load_page,
    "web" => web,
    "smartWidth" => smart_width,
});

group!(CropSettings {
    "left" => left,
    "top" => top,
    "width" => width,
    "height" => height,
});

group!(LoadGlobal {
    "cookieJar" => cookie_jar,
});

group!(LoadPage {
    "username" => username,
    "password" => password,
    "clientSslKeyPath" => client_ssl_key_path,
    "clientSslKeyPassword" => client_ssl_key_password,
    "clientSslCrtPath" => client_ssl_crt_path,
    "jsdelay" | "jsDelay" => js_delay,
    "windowStatus" => window_status,
    "zoomFactor" => zoom,
    "customHeaders" => custom_headers,
    "repeatCustomHeaders" => repeat_custom_headers,
    "cookies" => cookies,
    "post" => post,
    "blockLocalFileAccess" => block_local_file_access,
    "allowed" => allowed,
    "stopSlowScripts" => stop_slow_scripts,
    "debugJavascript" | "debugJavaScript" => debug_javascript,
    "loadErrorHandling" => load_error_handling,
    "mediaLoadErrorHandling" => media_load_error_handling,
    "proxy" => proxy,
    "runScript" => run_script,
    "checkboxSvg" => checkbox_svg,
    "checkboxCheckedSvg" => checkbox_checked_svg,
    "radiobuttonSvg" => radiobutton_svg,
    "radiobuttonCheckedSvg" => radiobutton_checked_svg,
    "cacheDir" => cache_dir,
    "bypassProxyForHosts" => bypass_proxy_for_hosts,
    "proxyHostNameLookup" => proxy_hostname_lookup,
    "printMediaType" => print_media_type,
});

group!(PostItem {
    "name" => name,
    "value" => value,
    "file" => file,
});

group!(Web {
    "background" => background,
    "loadImages" => load_images,
    "enableJavascript" | "enableJavaScript" => enable_javascript,
    "enableIntelligentShrinking" => enable_intelligent_shrinking,
    "minimumFontSize" => minimum_font_size as Unset(-1),
    "defaultEncoding" => default_encoding,
    "userStyleSheet" => user_style_sheet,
    "enablePlugins" => enable_plugins,
});

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// The names that a file of the original gives the fields of `type_name`.
    fn original_names(file: &str, type_name: &str) -> Vec<String> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src/lib");
        let source = std::fs::read_to_string(path.join(file)).expect("read the original");
        let start = format!("ReflectImpl({type_name} & c) {{");
        let (_, body) = source.split_once(&start).expect("the type");
        let (body, _) = body.split_once("\n\t}").or(body.split_once("\n}")).unwrap();
        let names: Vec<String> = body
            .lines()
            .filter_map(|line| {
                let line = line.trim();
                let reflected = line
                    .strip_prefix("WKHTMLTOPDF_REFLECT(")
                    .and_then(|rest| rest.split_once(')'));
                let added = line
                    .strip_prefix("ReflectClass::add(\"")
                    .and_then(|rest| rest.split_once('"'));
                Some(reflected.or(added)?.0.to_owned())
            })
            .collect();
        assert!(!names.is_empty(), "{type_name}");
        names
    }

    /// Give a setting a value it does not have, and read it back.
    fn assert_works(settings: &mut dyn Setting, name: &str) {
        let list = settings.get(&format!("{name}.size"));
        let name = match list.as_deref() {
            Some(size) => {
                assert_eq!(size, "0", "{name}");
                assert!(settings.set(&format!("{name}.append"), ""), "{name}");
                assert_eq!(settings.get(&format!("{name}.size")).unwrap(), "1");
                format!("{name}[0]")
            }
            None => name.to_owned(),
        };
        if name.ends_with("post[0]") {
            for field in ["name", "value", "file"] {
                assert_works(settings, &format!("{name}.{field}"));
            }
            return;
        }
        let before = settings.get(&name);
        assert!(before.is_some(), "{name} is unknown");
        const VALUES: [&str; 12] = [
            "true",
            "false",
            "7",
            "7in",
            "A5",
            "Landscape",
            "grayscale",
            "screen",
            "debug",
            "skip",
            "http://proxy:80",
            "a\nb",
        ];
        let is_set = VALUES.into_iter().any(|value| {
            before.as_deref() != Some(value)
                && settings.set(&name, value)
                && settings.get(&name).as_deref() == Some(value)
        });
        assert!(is_set, "{name} takes none of the values");
    }

    /// `groups` has the prefix, the file and the type of each group of names.
    fn assert_knows(settings: &mut dyn Setting, groups: &[(&str, &str, &str)]) {
        for (prefix, file, type_name) in groups {
            for name in original_names(file, type_name) {
                let path = format!("{prefix}{name}");
                let group = format!("{path}.");
                if !groups.iter().any(|(prefix, ..)| *prefix == group) {
                    assert_works(settings, &path);
                }
            }
        }
    }

    #[test]
    fn every_name_of_the_original_can_be_set_and_read() {
        assert_knows(
            &mut PdfGlobal::default(),
            &[
                ("", "pdfsettings.cc", "PdfGlobal"),
                ("size.", "pdfsettings.cc", "Size"),
                ("margin.", "pdfsettings.cc", "Margin"),
                ("load.", "reflect.cc", "LoadGlobal"),
            ],
        );
        assert_knows(
            &mut PdfObject::default(),
            &[
                ("", "pdfsettings.cc", "PdfObject"),
                ("toc.", "pdfsettings.cc", "TableOfContent"),
                ("header.", "pdfsettings.cc", "HeaderFooter"),
                ("footer.", "pdfsettings.cc", "HeaderFooter"),
                ("load.", "reflect.cc", "LoadPage"),
                ("web.", "reflect.cc", "Web"),
            ],
        );
        assert_knows(
            &mut ImageGlobal::default(),
            &[
                ("", "imagesettings.cc", "ImageGlobal"),
                ("loadGlobal.", "reflect.cc", "LoadGlobal"),
                ("loadPage.", "reflect.cc", "LoadPage"),
            ],
        );
    }

    #[test]
    fn unknown_names_are_refused() {
        let mut settings = PdfObject::default();
        for name in ["", "load", "nothing", "load.nothing", "page.nothing", "."] {
            assert!(!settings.set(name, "true"), "{name}");
            assert_eq!(settings.get(name), None, "{name}");
        }
    }

    #[test]
    fn values_that_cannot_be_read_change_nothing() {
        let mut settings = PdfGlobal::default();
        for (name, value) in [
            ("dpi", "abc"),
            ("dpi", ""),
            ("copies", "-1"),
            ("outline", "1"),
            ("outline", "False"),
            ("orientation", "sideways"),
            ("size.pageSize", "A44"),
            ("size.width", "wide"),
            ("margin.top", "-5mm"),
            ("logLevel", "loud"),
            ("quiet", "very"),
        ] {
            let before = settings.get(name);
            assert!(!settings.set(name, value), "{name}={value}");
            assert_eq!(settings.get(name), before, "{name}={value}");
        }
    }

    #[test]
    fn lists_are_edited_as_in_the_original() {
        let mut load = LoadPage::default();
        for name in ["cookies[0]", "cookies.last", "cookies.first", "cookies.0"] {
            assert!(!load.set(name, "a\nb"), "{name}");
            assert_eq!(load.get(name), None, "{name}");
        }
        assert!(load.set("cookies.append", "is not looked at"));
        assert!(load.set("cookies[0]", "b\n2"));
        assert!(load.set("cookies.append", ""));
        assert!(load.set("cookies.last", "c\n3"));
        assert!(load.set("cookies.prepend", ""));
        assert!(load.set("cookies.first", "a\n1"));
        assert_eq!(load.get("cookies[1]").as_deref(), Some("b\n2"));
        for size in ["size", "length", "count"] {
            let size = load.get(&format!("cookies.{size}"));
            assert_eq!(size.as_deref(), Some("3"));
        }
        assert!(!load.set("cookies[3]", "d\n4"));
        assert!(!load.set("cookies[0]", "no value"));
        assert!(!load.set("cookies.delete", "3"));
        assert!(load.set("cookies.delete", "1"));
        let pair = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        assert_eq!(load.cookies, [pair("a", "1"), pair("c", "3")]);
        assert!(load.set("cookies.clear", ""));
        assert!(load.cookies.is_empty());
    }

    #[test]
    fn elements_of_a_list_can_have_names() {
        let mut load = LoadPage::default();
        assert!(load.set("post.append", ""));
        assert!(load.set("post[0].name", "upload"));
        assert!(load.set("post.last.value", "file.txt"));
        assert!(load.set("post.first.file", "true"));
        assert!(!load.set("post[0]", "upload"));
        let item = &load.post[0];
        assert_eq!((&*item.name, &*item.value), ("upload", "file.txt"));
        assert!(item.file);
    }

    #[test]
    fn quiet_sets_the_log_level() {
        let mut settings = PdfGlobal::default();
        assert!(settings.set("quiet", "true"));
        assert_eq!(settings.log_level, LogLevel::None);
        assert!(settings.set("quiet", "false"));
        assert_eq!(settings.get("logLevel").as_deref(), Some("info"));
    }

    #[test]
    fn the_defaults_of_the_original_count_as_not_given() {
        let mut settings = PdfGlobal::default();
        assert_eq!(settings.get("dpi").as_deref(), Some("96"));
        assert!(settings.set("dpi", "300"));
        assert_eq!(settings.dpi, Some(300));
        assert!(settings.set("dpi", "96"));
        assert_eq!(settings.dpi, None);
        assert_eq!(settings.get("margin.left").as_deref(), Some("10mm"));
    }
}
