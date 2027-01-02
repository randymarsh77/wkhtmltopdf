//! Which local files a page may use: `--disable-local-file-access` and
//! `--allow`.
//!
//! As in the original, a page may always use itself, and whatever is in a folder
//! that is allowed.  Links are followed first: what counts is where a file is,
//! not what it is called.
//!
//! `chrome` and `qt` ask before they load something, which [`FileGuard`]
//! answers.  `webkit` cannot ask, so it gets rules for the URLs instead, from
//! `content_rules`.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use percent_encoding::{percent_decode_str, AsciiSet};
use wkhtmltopdf_settings::LoadPage;

use crate::load_error::LoadError;
use crate::renderer::{path_url, HtmlInput, NOT_IN_ANY_PATH, NOT_IN_A_PATH};

/// The local files that pages may use besides themselves.
#[derive(Debug, Clone, Default)]
pub struct FileAccess {
    /// Files, and folders with all that is in them.  `None` allows every file.
    allowed: Option<Vec<PathBuf>>,
}

impl FileAccess {
    /// Only these files, and what is in these folders.
    pub fn only(allowed: impl IntoIterator<Item = PathBuf>) -> Self {
        Self {
            allowed: Some(allowed.into_iter().collect()),
        }
    }

    /// Follow the settings of a page.
    ///
    /// The original blocks files unless told not to, so whoever allows some
    /// expects that the others are blocked.
    pub fn from_settings(load: &LoadPage) -> Self {
        if load.block_local_file_access || !load.allowed.is_empty() {
            Self::only(load.allowed.iter().map(PathBuf::from))
        } else {
            Self::default()
        }
    }

    /// What to ask while this page loads.
    pub(crate) fn guard(&self, page: &HtmlInput) -> FileGuard {
        // What does not exist is not found later either.
        let allowed = self.allowed.as_ref().map(|allowed| {
            let paths = allowed.iter().map(PathBuf::as_path).chain(page.path());
            paths.filter_map(|path| path.canonicalize().ok()).collect()
        });
        FileGuard {
            allowed,
            blocked: Mutex::default(),
        }
    }

    /// The rules that make WebKit block the other files, or `None` if every file
    /// is allowed.  They are in the format of content blockers:
    /// <https://developer.apple.com/documentation/safariservices/creating-a-content-blocker>.
    #[cfg_attr(not(any(has_webkit, test)), allow(dead_code))]
    pub(crate) fn content_rules(&self, page: &HtmlInput) -> Option<String> {
        let allowed = self.allowed.as_ref()?;
        let rule = |action: &str, filter: String| {
            serde_json::json!({
                "trigger": { "url-filter": filter, "url-filter-is-case-sensitive": true },
                "action": { "type": action },
            })
        };
        // The last rule that says something about a URL wins.
        let mut rules = vec![rule("block", "^file:".into())];
        for url in allowed_urls(allowed, page) {
            let url = escape_filter(&url);
            if url.ends_with('/') {
                rules.push(rule("ignore-previous-rules", format!("^{url}")));
            } else {
                rules.push(rule("ignore-previous-rules", format!("^{url}$")));
                rules.push(rule("ignore-previous-rules", format!("^{url}[?#]")));
            }
        }
        // An escaped slash can hide a way out of a folder.
        rules.push(rule("block", "^file:[^?#]*%2[fF]".into()));
        Some(serde_json::Value::from(rules).to_string())
    }
}

/// What browsers escape in a path, besides letters that are not ASCII.  They do
/// not agree, and leave what is escaped already as it is.
const ESCAPED: [&AsciiSet; 3] = [NOT_IN_A_PATH, &NOT_IN_A_PATH.add(b'^'), NOT_IN_ANY_PATH];

/// The URLs under which a page can use what is allowed.  Those of folders end
/// with a slash.
///
/// A rule for URLs knows nothing of links.  So this finds the names that what is
/// allowed has for a page that was opened by way of a link.  A link in an allowed
/// folder is not looked at.
fn allowed_urls(allowed: &[PathBuf], page: &HtmlInput) -> BTreeSet<String> {
    let mut paths = BTreeSet::new();
    let mut page_folder = PathBuf::new();
    let mut folders = vec![PathBuf::from("/")];
    if cfg!(target_os = "macos") {
        // Links that everybody uses, to folders in /private.
        folders.extend(["/tmp", "/var", "/etc"].map(PathBuf::from));
    }
    if let Some(path) = page.path() {
        let path = lexical(path);
        page_folder.extend(path.parent());
        folders.extend(path.ancestors().skip(1).map(Path::to_owned));
        paths.insert((path, false));
    }
    for path in allowed {
        let Ok(real) = path.canonicalize() else {
            continue;
        };
        let is_folder = real.is_dir();
        let named = lexical(path);
        if named.canonicalize().is_ok_and(|path| path == real) {
            paths.insert((named, is_folder));
        }
        for folder in &folders {
            let Ok(real_folder) = folder.canonicalize() else {
                continue;
            };
            if real_folder.starts_with(&real) {
                paths.insert((folder.clone(), true));
            } else if let Ok(rest) = real.strip_prefix(&real_folder) {
                paths.insert((folder.join(rest), is_folder));
            }
        }
    }
    paths
        .iter()
        .flat_map(|(path, is_folder)| named_urls(path, *is_folder, &page_folder))
        .collect()
}

/// The URLs that browsers make of a path, for a page in `page_folder`.
fn named_urls(path: &Path, is_folder: bool, page_folder: &Path) -> BTreeSet<String> {
    // A relative URL starts like that of the page, which is one of ours, and goes
    // on as the page has it.
    let shared: PathBuf = path
        .components()
        .zip(page_folder.components())
        .take_while(|(a, b)| a == b)
        .map(|(component, _)| component)
        .collect();
    let start = path_url(&shared, NOT_IN_ANY_PATH);
    let mut urls = BTreeSet::new();
    for escaped in ESCAPED {
        let mut url = path_url(path, escaped);
        if is_folder && !url.ends_with('/') {
            url.push('/');
        }
        let rest = &url[path_url(&shared, escaped).len()..];
        urls.insert(format!("{start}{rest}"));
        urls.insert(url);
    }
    urls
}

/// The absolute path without `.` and `..`, as a browser reads it in a URL.
fn lexical(path: &Path) -> PathBuf {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            other => result.push(other),
        }
    }
    result
}

/// Escape what means something in the filter of a rule.
fn escape_filter(url: &str) -> String {
    let mut filter = String::new();
    for c in url.chars() {
        if r"\^$.|?*+()[]{}".contains(c) {
            filter.push('\\');
        }
        filter.push(c);
    }
    filter
}

/// Says which files a page may load, and remembers those it may not.
#[derive(Debug)]
pub(crate) struct FileGuard {
    /// Without links.  `None` allows every file.
    allowed: Option<Vec<PathBuf>>,
    blocked: Mutex<Vec<String>>,
}

impl FileGuard {
    /// Whether some files are blocked.
    pub(crate) fn is_needed(&self) -> bool {
        self.allowed.is_some()
    }

    /// Whether the page may load this URL.
    pub(crate) fn allows(&self, url: &str) -> bool {
        let Some(allowed) = &self.allowed else {
            return true;
        };
        let is_file = url
            .get(..5)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file:"));
        if !is_file {
            return true;
        }
        let path = file_path(url);
        let real = path.as_ref().and_then(|path| path.canonicalize().ok());
        if real.is_some_and(|real| allowed.iter().any(|allowed| real.starts_with(allowed))) {
            return true;
        }
        let name = path.map_or(url.to_owned(), |path| path.display().to_string());
        // A list is whole whatever happened to another thread.
        let mut blocked = self.blocked.lock().unwrap_or_else(PoisonError::into_inner);
        if !blocked.contains(&name) {
            blocked.push(name);
        }
        false
    }

    /// Those of the parts of a page that an engine could not show that are not there.
    /// Others are blocked, or are files that it could not read, such as broken pictures.
    pub(crate) fn missing(&self, parts: Vec<LoadError>) -> Vec<LoadError> {
        let is_missing = |part: &LoadError| {
            let scheme = part.url.split(':').next().unwrap_or_default();
            if ["about", "blob", "data"].contains(&scheme) || !self.allows(&part.url) {
                return false;
            }
            let file = (scheme == "file").then(|| file_path(&part.url)).flatten();
            !file.is_some_and(|file| std::fs::File::open(file).is_ok())
        };
        parts.into_iter().filter(is_missing).collect()
    }

    /// A message for each file that was blocked.
    pub(crate) fn warnings(&self) -> Vec<String> {
        let blocked = self.blocked.lock().unwrap_or_else(PoisonError::into_inner);
        let message = |name| format!("Blocked access to file {name}");
        blocked.iter().map(message).collect()
    }
}

/// The path that a `file:` URL names, unless it is on another computer.
fn file_path(url: &str) -> Option<PathBuf> {
    let rest = url.get(5..)?.strip_prefix("//")?;
    let end = rest.find(['?', '#']).unwrap_or(rest.len());
    let slash = rest[..end].find('/')?;
    let (host, path) = rest[..end].split_at(slash);
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        return None;
    }
    let path: Vec<u8> = percent_decode_str(path).collect();
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Some(std::ffi::OsString::from_vec(path).into())
    }
    #[cfg(not(unix))]
    {
        // file:///C:/dir/page.html is C:/dir/page.html.
        let path = String::from_utf8(path).ok()?;
        Some(path.trim_start_matches('/').into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_url(path: &Path) -> String {
        path_url(path, NOT_IN_A_PATH)
    }

    /// A folder with `in.html`, `secret.html` and `assets/a b.png`.
    fn site() -> tempfile::TempDir {
        let site = tempfile::tempdir().expect("temp dir");
        std::fs::create_dir(site.path().join("assets")).expect("a folder");
        for name in ["in.html", "secret.html", "assets/a b.png"] {
            std::fs::write(site.path().join(name), "x").expect("a file");
        }
        site
    }

    #[test]
    fn every_file_is_allowed_unless_told_otherwise() {
        let access = FileAccess::from_settings(&LoadPage::default());
        let page = HtmlInput::File("in.html".into());
        assert!(access.guard(&page).allows("file:///etc/passwd"));
        assert!(access.content_rules(&page).is_none());
    }

    #[test]
    fn allowing_a_file_blocks_the_others() {
        let load = LoadPage {
            allowed: vec!["/tmp".into()],
            ..LoadPage::default()
        };
        assert!(FileAccess::from_settings(&load).allowed.is_some());
    }

    #[test]
    fn a_page_may_use_itself_and_what_is_allowed() {
        let site = site();
        let url = |name: &str| file_url(&site.path().join(name));
        let page = HtmlInput::File(site.path().join("in.html"));

        let guard = FileAccess::only([]).guard(&page);
        assert!(guard.allows(&url("in.html")));
        assert!(guard.allows(&format!("{}?a#b", url("in.html"))));
        assert!(guard.allows("https://example.com/file:///etc/passwd"));
        assert!(guard.allows("data:text/html,x"));
        assert!(guard.warnings().is_empty());
        assert!(!guard.allows(&url("assets/a b.png")));
        assert!(!guard.allows(&url("assets/a b.png")));
        assert_eq!(guard.warnings().len(), 1);
        assert!(guard.warnings()[0].ends_with("a b.png"));

        let guard = FileAccess::only([site.path().join("assets")]).guard(&page);
        assert!(guard.allows(&url("assets/a b.png")));
        for blocked in ["secret.html", "assets/../secret.html", "", "assets/none"] {
            assert!(!guard.allows(&url(blocked)), "{blocked}");
        }
        let hidden = url("assets/").to_string() + "..%2Fsecret.html";
        assert!(!guard.allows(&hidden), "{hidden}");
        let upper = url("secret.html").replacen("file:", "FILE:", 1);
        assert!(!guard.allows(&upper), "{upper}");
        assert!(!guard.allows("file://server/share/a.png"));
        assert!(!guard.allows("file:"));
    }

    #[test]
    fn only_what_is_not_there_is_missing() {
        let site = site();
        let url = |name: &str| file_url(&site.path().join(name));
        let page = HtmlInput::File(site.path().join("in.html"));
        let missing = |access: &FileAccess| {
            let urls = [
                url("assets/a b.png"),
                url("none.png"),
                "data:,x".into(),
                "cid:1".into(),
                "http://a/b".into(),
            ];
            let parts = urls.map(|url| LoadError {
                url,
                ..LoadError::default()
            });
            let guard = access.guard(&page);
            let missing = guard.missing(parts.into()).into_iter();
            (missing.map(|part| part.url).collect(), guard.warnings())
        };
        let elsewhere = ["cid:1".to_owned(), "http://a/b".to_owned()];
        let (parts, warnings): (Vec<_>, _) = missing(&FileAccess::default());
        assert_eq!(parts, [&[url("none.png")], &elsewhere[..]].concat());
        assert!(warnings.is_empty(), "{warnings:?}");
        // Nobody is told whether it is there.
        let (parts, warnings): (Vec<_>, _) = missing(&FileAccess::only([]));
        assert_eq!(parts, elsewhere);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
    }

    #[test]
    #[cfg(unix)]
    fn links_are_followed_first() {
        let site = site();
        let link = site.path().join("assets/link.html");
        std::os::unix::fs::symlink(site.path().join("secret.html"), &link).expect("a link");
        let page = HtmlInput::File(site.path().join("in.html"));
        let guard = FileAccess::only([site.path().join("assets")]).guard(&page);
        assert!(!guard.allows(&file_url(&link)));
        let guard = FileAccess::only([link]).guard(&page);
        assert!(guard.allows(&file_url(&site.path().join("secret.html"))));
    }

    #[test]
    #[cfg(unix)]
    fn rules_know_the_names_a_page_uses() {
        let site = site();
        let real = site.path().canonicalize().expect("a folder");
        let link = real.join("link");
        std::os::unix::fs::symlink(&real, &link).expect("a link");
        let page = HtmlInput::File(link.join("in.html"));

        let urls = allowed_urls(&[], &page);
        assert_eq!(urls, [file_url(&link.join("in.html"))].into());

        // However the folder was named.
        for allowed in [real.join("assets"), link.join("assets/../assets")] {
            let urls = allowed_urls(&[allowed], &page);
            for folder in [&real, &link] {
                let url = file_url(&folder.join("assets")) + "/";
                assert!(urls.contains(&url), "{url} is not in {urls:?}");
                assert!(!urls.contains(&(file_url(folder) + "/")), "{urls:?}");
            }
        }
        // A folder around the page.
        let urls = allowed_urls(std::slice::from_ref(&real), &page);
        assert!(urls.contains(&(file_url(&link) + "/")), "{urls:?}");
        assert!(!urls.contains("file:///"), "{urls:?}");
    }

    #[test]
    #[cfg(unix)]
    fn names_are_escaped_in_rules() {
        assert_eq!(escape_filter("a.b(1)"), r"a\.b\(1\)");
        let page = HtmlInput::File("/none/[1].html".into());
        let rules = FileAccess::only([]).content_rules(&page).expect("rules");
        let rules: serde_json::Value = serde_json::from_str(&rules).expect("JSON");
        let filters: Vec<&str> = rules
            .as_array()
            .expect("a list")
            .iter()
            .filter_map(|rule| rule["trigger"]["url-filter"].as_str())
            .collect();
        assert_eq!(filters.first(), Some(&"^file:"));
        assert!(filters.contains(&r"^file:///none/%5B1%5D\.html$"));
        assert!(filters.contains(&r"^file:///none/\[1\]\.html$"));

        // The start is as in the URL of the page, the rest as the page has it.
        let folder = Path::new("/none/[1]");
        let urls = named_urls(&folder.join("[2]"), true, folder);
        assert!(urls.contains("file:///none/%5B1%5D/[2]/"), "{urls:?}");
        assert_eq!(filters.last(), Some(&"^file:[^?#]*%2[fF]"));
    }
}
