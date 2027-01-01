//! The style sheet of `--user-style-sheet`, as text that means the same wherever it is
//! put: with what it imports in it, and absolute URLs.
//!
//! The engines take a text and not a URL, and do not load what it imports.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use url::Url;
use wkhtmltopdf_settings::LoadPage;

use crate::file_access::{FileAccess, FileGuard};
use crate::renderer::HtmlInput;

/// A text and the URL that it is from, or why there is none.
type Answer = Result<(String, String), String>;

/// Reads style sheets, and remembers those of servers.  A page with headers is printed
/// many times.
#[derive(Debug, Default)]
pub struct UserStyles(Mutex<HashMap<String, Answer>>);

impl UserStyles {
    /// Forget what servers said.
    pub fn clear(&self) {
        // The map is whole whatever happened to another thread.
        let mut answers = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        answers.clear();
    }

    /// Read a style sheet, which is a URL or the path of a file.  Also gives what went
    /// wrong, for the user.
    ///
    /// As in the original, what it imports has to be allowed if it is a local file, and
    /// the style sheet itself does not.
    pub(crate) fn read(
        &self,
        source: &str,
        load: &LoadPage,
        files: &FileAccess,
    ) -> (Option<Arc<str>>, Vec<String>) {
        let url = match to_url(source) {
            Ok(url) => url,
            Err(e) => return (None, vec![unread(source, &e)]),
        };
        let path = url.to_file_path().unwrap_or_default();
        let mut reader = Reader {
            styles: self,
            load,
            files: files.guard(&HtmlInput::File(path)),
            warnings: Vec::new(),
        };
        let css = reader.sheet(&url, source, &[]);
        let mut warnings = reader.warnings;
        warnings.extend(reader.files.warnings());
        (css.map(Arc::from), warnings)
    }

    fn get(&self, url: &str, load: &LoadPage) -> Answer {
        let mut answers = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let answer = answers.entry(url.to_owned());
        answer
            .or_insert_with(|| crate::http::get_text(url, load))
            .clone()
    }
}

fn unread(name: &str, error: &str) -> String {
    format!("could not read the style sheet {name} of --user-style-sheet: {error}")
}

fn to_url(source: &str) -> Result<Url, String> {
    let has_scheme = ["http://", "https://", "file://"].iter().any(|scheme| {
        let start = source.get(..scheme.len());
        start.is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    });
    if has_scheme {
        return Url::parse(source).map_err(|e| e.to_string());
    }
    let path = std::path::absolute(source).map_err(|e| e.to_string())?;
    Url::from_file_path(path).map_err(|()| "it has no path".into())
}

struct Reader<'a> {
    styles: &'a UserStyles,
    load: &'a LoadPage,
    files: FileGuard,
    warnings: Vec<String>,
}

impl Reader<'_> {
    /// The text of a style sheet with all that it imports.  `name` is for the user, and
    /// `parents` are those that import it.
    fn sheet(&mut self, url: &Url, name: &str, parents: &[&Url]) -> Option<String> {
        let (css, url) = match self.text(url) {
            Ok(read) => read,
            Err(e) => {
                self.warnings.push(unread(name, &e));
                return None;
            }
        };
        let css = css.strip_prefix('\u{feff}').unwrap_or(&css);
        let parents = [parents, &[&url]].concat();
        let mut result = String::new();
        let mut rest = css;
        loop {
            let (before, import, after) = next_import(rest);
            result += before;
            let Some(import) = import else { break };
            rest = after;
            result += &self.import(&import, &url, &parents);
        }
        result += &with_absolute_urls(rest, &url);
        Some(result)
    }

    /// What takes the place of a rule that imports something.
    fn import(&mut self, import: &Import, base: &Url, parents: &[&Url]) -> String {
        let name = import.url.as_str();
        let url = match base.join(name) {
            Ok(url) => url,
            Err(e) => {
                self.warnings.push(unread(name, &e.to_string()));
                return String::new();
            }
        };
        // It is in there already.
        if parents.contains(&&url) {
            return String::new();
        }
        let is_file = url.scheme() == "file";
        if is_file && base.scheme() != "file" {
            let why = "a style sheet from a server may not use local files";
            self.warnings.push(unread(name, why));
            return String::new();
        }
        // The guard says what it blocks.
        if is_file && !self.files.allows(url.as_str()) {
            return String::new();
        }
        let Some(css) = self.sheet(&url, name, parents) else {
            return String::new();
        };
        let mut block = format!("{css}\n");
        if let Some(layer) = &import.layer {
            block = format!("@layer {layer} {{{block}}}");
        }
        if let Some(supports) = &import.supports {
            block = format!("@supports ({supports}) {{{block}}}");
        }
        if !import.media.is_empty() {
            block = format!("@media {} {{{block}}}", import.media);
        }
        block
    }

    /// The text at a URL, and where it is in the end.
    fn text(&self, url: &Url) -> Result<(String, Url), String> {
        if url.scheme() != "file" {
            let (css, from) = self.styles.get(url.as_str(), self.load)?;
            return Ok((css, Url::parse(&from).unwrap_or_else(|_| url.clone())));
        }
        let path = url.to_file_path();
        let path = path.map_err(|()| "it is not on this computer")?;
        let css = std::fs::read(path).map_err(|e| e.to_string())?;
        Ok((String::from_utf8_lossy(&css).into_owned(), url.clone()))
    }
}

// ---------------------------------------------------------------------------
// The text
// ---------------------------------------------------------------------------

/// A piece of a style sheet.
enum Token<'a> {
    Comment,
    /// What is between the quotes, without escapes.
    Text(String),
    /// The same for what is in `url()`.
    Url(String),
    /// Any other character, or a name.
    Other(&'a str),
}

/// The first piece of a text that is not empty, and its length.
fn next_token(css: &str) -> (Token<'_>, usize) {
    if let Some(comment) = css.strip_prefix("/*") {
        let length = comment.find("*/").map_or(css.len(), |end| end + 4);
        return (Token::Comment, length);
    }
    if let Some((text, length)) = quoted(css) {
        return (Token::Text(text), length);
    }
    let name = css.find(|c: char| !is_in_a_name(c)).unwrap_or(css.len());
    if css[..name].eq_ignore_ascii_case("url") && css[name..].starts_with('(') {
        if let Some((url, length)) = in_brackets(&css[name + 1..]) {
            return (Token::Url(url), name + 1 + length);
        }
    }
    let first = css.chars().next().map_or(0, char::len_utf8);
    let length = if css.starts_with('\\') {
        // Whatever it is, it has no meaning.
        first + css[first..].chars().next().map_or(0, char::len_utf8)
    } else {
        name.max(first)
    };
    (Token::Other(&css[..length]), length)
}

fn is_in_a_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii()
}

/// The text between the quotes that `css` starts with, and the length with them.
fn quoted(css: &str) -> Option<(String, usize)> {
    let quote = css.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let mut is_escaped = false;
    let end = css[1..].find(|c: char| {
        let is_end = !is_escaped && c == quote;
        is_escaped = c == '\\' && !is_escaped;
        is_end
    });
    let end = end.map(|at| at + 1);
    let text = &css[1..end.unwrap_or(css.len())];
    Some((unescape(text), end.map_or(css.len(), |end| end + 1)))
}

/// The URL of a `url(`, after that, and the length with the closing bracket.
fn in_brackets(css: &str) -> Option<(String, usize)> {
    let start = css.len() - css.trim_start().len();
    let (url, length) = quoted(&css[start..]).or_else(|| {
        let mut is_escaped = false;
        let end = css[start..].find(|c: char| {
            let is_end = !is_escaped && (c == ')' || c.is_whitespace());
            is_escaped = c == '\\' && !is_escaped;
            is_end
        })?;
        Some((unescape(&css[start..start + end]), end))
    })?;
    let rest = &css[start + length..];
    let end = rest.len() - rest.trim_start().len();
    rest[end..]
        .starts_with(')')
        .then_some((url, start + length + end + 1))
}

/// The text without backslashes.
fn unescape(text: &str) -> String {
    let mut result = String::new();
    let mut rest = text.chars().peekable();
    while let Some(c) = rest.next() {
        if c != '\\' {
            result.push(c);
            continue;
        }
        let mut code = String::new();
        while let Some(digit) = rest.next_if(|c| c.is_ascii_hexdigit() && code.len() < 6) {
            code.push(digit);
        }
        if let Ok(code) = u32::from_str_radix(&code, 16) {
            result.push(char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER));
            rest.next_if(|c| c.is_whitespace());
        } else {
            // A line that goes on in the next one.
            result.extend(rest.next().filter(|c| *c != '\n'));
        }
    }
    result
}

/// A rule that imports another style sheet.
#[derive(Debug, PartialEq)]
struct Import {
    url: String,
    /// The name of the layer that it goes to, which may be empty.
    layer: Option<String>,
    supports: Option<String>,
    media: String,
}

/// What comes before the next rule that imports something, the rule, and what follows
/// it.  Such rules have to be the first ones.
fn next_import(css: &str) -> (&str, Option<Import>, &str) {
    let mut at = 0;
    loop {
        let rest = &css[at..];
        at += rest.len() - rest.trim_start().len();
        let rest = &css[at..];
        let is_rule = |name: &str| {
            let start = rest.get(..name.len());
            let is_same = start.is_some_and(|start| start.eq_ignore_ascii_case(name));
            is_same && !rest[name.len()..].starts_with(is_in_a_name)
        };
        if rest.starts_with("/*") {
            at += next_token(rest).1;
        } else if let Some(length) = ["<!--", "-->"]
            .iter()
            .find_map(|mark| rest.starts_with(mark).then_some(mark.len()))
        {
            at += length;
        } else if is_rule("@import") {
            let (rule, length) = statement(&rest["@import".len()..]);
            let end = at + "@import".len() + length;
            // A rule that is wrong is not there.
            match read_import(rule) {
                Some(import) => return (&css[..at], Some(import), &css[end..]),
                None => at = end,
            }
        } else if is_rule("@charset") || (is_rule("@layer") && is_statement(rest)) {
            at += statement(rest).1;
        } else {
            return ("", None, css);
        }
    }
}

/// What is before the next semicolon, and the length with it.
fn statement(css: &str) -> (&str, usize) {
    let mut at = 0;
    while at < css.len() {
        let (token, length) = next_token(&css[at..]);
        if matches!(token, Token::Other(";")) {
            return (&css[..at], at + length);
        }
        at += length;
    }
    (css, css.len())
}

/// Whether a rule has no block.
fn is_statement(css: &str) -> bool {
    !statement(css).0.contains('{')
}

/// Read what follows `@import`, up to the semicolon.
fn read_import(rule: &str) -> Option<Import> {
    let mut rest = rule.trim();
    let url = loop {
        if rest.is_empty() {
            return None;
        }
        let (token, length) = next_token(rest);
        rest = rest[length..].trim_start();
        match token {
            Token::Comment => {}
            Token::Text(url) | Token::Url(url) => break url,
            Token::Other(_) => return None,
        }
    };
    let starts_with = |text: &str, name: &str| {
        let start = text.get(..name.len());
        start.is_some_and(|start| start.eq_ignore_ascii_case(name))
    };
    let mut layer = None;
    if starts_with(rest, "layer(") {
        let (name, length) = until_bracket(&rest["layer(".len()..])?;
        layer = Some(name.trim().to_owned());
        rest = rest["layer(".len() + length..].trim_start();
    } else if starts_with(rest, "layer") && !rest["layer".len()..].starts_with(is_in_a_name) {
        layer = Some(String::new());
        rest = rest["layer".len()..].trim_start();
    }
    let mut supports = None;
    if starts_with(rest, "supports(") {
        let (condition, length) = until_bracket(&rest["supports(".len()..])?;
        supports = Some(condition.to_owned());
        rest = rest["supports(".len() + length..].trim_start();
    }
    Some(Import {
        url,
        layer,
        supports,
        media: rest.to_owned(),
    })
}

/// What is before the closing bracket, and the length with it.
fn until_bracket(css: &str) -> Option<(&str, usize)> {
    let mut depth = 0;
    let mut at = 0;
    while at < css.len() {
        let (token, length) = next_token(&css[at..]);
        match token {
            Token::Other("(") => depth += 1,
            Token::Other(")") if depth == 0 => return Some((&css[..at], at + length)),
            Token::Other(")") => depth -= 1,
            _ => {}
        }
        at += length;
    }
    None
}

/// The text means the same in another place.
fn with_absolute_urls(css: &str, base: &Url) -> String {
    let mut result = String::new();
    let mut at = 0;
    while at < css.len() {
        let (token, length) = next_token(&css[at..]);
        let absolute = match token {
            Token::Url(url) if !url.is_empty() && !url.starts_with('#') => base.join(&url).ok(),
            _ => None,
        };
        match absolute {
            // A JSON string is one for CSS too, as long as it has no control characters.
            Some(url) => result += &format!("url({})", serde_json::Value::from(url.as_str())),
            None => result += &css[at..at + length],
        }
        at += length;
    }
    result
}

/// The same for an engine that prints with the media type `print`, to look as on the
/// screen: what asks for `print` never applies, and what asks for `screen` always does.
/// See also `screen_styles.js`, which does this for the styles of the page.
#[cfg_attr(
    not(any(all(has_webkit, target_os = "linux"), feature = "qt-webkit", test)),
    allow(dead_code)
)]
pub(crate) fn with_screen_styles(css: &str) -> String {
    let mut result = String::new();
    let mut at = 0;
    let mut is_query = false;
    // A media type comes first in a query, or after `not` or `only`.
    let mut may_be_type = false;
    while at < css.len() {
        let (token, length) = next_token(&css[at..]);
        let text = &css[at..at + length];
        at += length;
        let mut replaced = text;
        if let Token::Other(name) = token {
            match name.to_ascii_lowercase().as_str() {
                "media" if result.ends_with('@') => (is_query, may_be_type) = (true, true),
                "{" | ";" => is_query = false,
                "," => may_be_type = true,
                "not" | "only" => {}
                name if name.trim().is_empty() => {}
                name => {
                    if is_query && may_be_type {
                        replaced = match name {
                            "print" => "speech",
                            "screen" => "all",
                            _ => text,
                        };
                    }
                    may_be_type = false;
                }
            }
        }
        result += replaced;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(css: &str) -> String {
        let base = Url::parse("http://a/css/main.css").expect("a URL");
        with_absolute_urls(css, &base)
    }

    #[test]
    fn urls_become_absolute() {
        assert_eq!(
            urls("a { background: url( '../b c.png' ) }"),
            r#"a { background: url("http://a/b%20c.png") }"#
        );
        assert_eq!(
            urls(r"a { background: URL(b\)c.png), url(/d) }"),
            r#"a { background: url("http://a/css/b)c.png"), url("http://a/d") }"#
        );
        for same in [
            "/* url(a.png) */ a::before { content: 'url(a.png) \\' url(b)' }",
            "a { mask: url(#b); background: my-url(c); color: red",
            "a { background: url(\"http://b/c\"), url() }",
            "é { content: '",
            "a { b: url(c d) }",
        ] {
            assert_eq!(urls(same), same);
        }
        let data = urls("a { background: url(data:image/png;base64,AA==) }");
        assert_eq!(
            data,
            r#"a { background: url("data:image/png;base64,AA==") }"#
        );
    }

    #[test]
    fn escapes_are_read() {
        assert_eq!(unescape(r"a\28 b\e9 \\c\"), "a(bé\\c");
        assert_eq!(unescape("a\\\nb"), "ab");
    }

    #[test]
    fn rules_that_import_are_read() {
        let import = |url: &str, layer: Option<&str>, supports: Option<&str>, media: &str| {
            Some(Import {
                url: url.into(),
                layer: layer.map(String::from),
                supports: supports.map(String::from),
                media: media.into(),
            })
        };
        for (rule, expected) in [
            (" 'a.css'", import("a.css", None, None, "")),
            ("/**/url(a;b.css)", import("a;b.css", None, None, "")),
            (
                "url(\"a.css\") layer screen and (min-width: 1px), print",
                import(
                    "a.css",
                    Some(""),
                    None,
                    "screen and (min-width: 1px), print",
                ),
            ),
            (
                "'a' layer(b.c) supports((d: e) or (f: g)) print",
                import("a", Some("b.c"), Some("(d: e) or (f: g)"), "print"),
            ),
            (" nothing", None),
            ("", None),
        ] {
            assert_eq!(read_import(rule), expected, "{rule}");
        }
        let css = "@charset 'x'; <!-- /*;*/ @layer a, b;\n@IMPORT 'c';a { }";
        let (before, rule, after) = next_import(css);
        assert!(before.ends_with("b;\n"), "{before}");
        assert_eq!(rule, import("c", None, None, ""));
        assert_eq!(after, "a { }");
        for none in [
            "a { } @import 'b';",
            "@layer a { } @import 'b';",
            "@imports 'b';",
        ] {
            assert_eq!(next_import(none), ("", None, none));
        }
    }

    #[test]
    fn media_types_are_those_of_the_screen() {
        for (css, expected) in [
            (
                "@media print { @media only screen and (color), not print{} } print {}",
                "@media speech { @media only all and (color), not speech{} } print {}",
            ),
            (
                "@MEDIA Screen{} @media (print), (a) and (screen) {} @media tv, print;",
                "@MEDIA all{} @media (print), (a) and (screen) {} @media tv, speech;",
            ),
            (
                "a { content: '@media print {' } /* @media print */ @media/**/print {}",
                "a { content: '@media print {' } /* @media print */ @media/**/speech {}",
            ),
        ] {
            assert_eq!(with_screen_styles(css), expected);
        }
    }

    #[test]
    fn what_a_style_sheet_imports_is_in_it() {
        let folder = tempfile::tempdir().expect("temp dir");
        let write = |name: &str, css: &str| {
            let path = folder.path().join(name);
            std::fs::create_dir_all(path.parent().expect("a folder")).expect("make it");
            std::fs::write(&path, css).expect("write a style sheet");
            path.to_str().expect("UTF-8").to_owned()
        };
        // It imports itself, by way of another one.
        let main = write(
            "main.css",
            "\u{feff}@import 'more/a.css' print; @import 'none.css'; b { }",
        );
        let other = write("more/a.css", "@import '../main.css'; a { b: url(c) }");
        let load = LoadPage::default();
        let styles = UserStyles::default();
        let (css, warnings) = styles.read(&main, &load, &FileAccess::default());
        let css = css.expect("a style sheet");
        assert!(css.contains("@media print {"), "{css}");
        assert!(css.contains("more/c\")"), "{css}");
        assert!(css.ends_with("b { }"), "{css}");
        assert!(!css.contains('@') || css.matches('@').count() == 1, "{css}");
        let [warning] = &warnings[..] else {
            panic!("{warnings:?}");
        };
        assert!(warning.contains("none.css"), "{warning}");

        // Only what is allowed, but always the style sheet itself.
        let (css, warnings) = styles.read(&main, &load, &FileAccess::only([]));
        assert_eq!(css.expect("a style sheet").trim(), "b { }");
        assert!(warnings[0].contains("a.css"), "{warnings:?}");
        let allowed = FileAccess::only([other.into()]);
        let (css, _) = styles.read(&main, &load, &allowed);
        assert!(css.expect("a style sheet").contains("@media print {"));
    }
}
