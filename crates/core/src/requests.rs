//! What goes along with the requests of a page: `--cookie`, `--custom-header`,
//! `--username`, `--password`, `--post` and `--post-file`, and the proxy to ask.
//!
//! The original sends cookies and passwords to whoever the page loads something
//! from.  Here they are for the page's own host only, and for those below it, so
//! that others who have a picture or a script on the page do not get them.  A local
//! page has no host, and then they are for all hosts that its text names.

use std::net::Ipv4Addr;

use wkhtmltopdf_settings::{LoadPage, PostItem};

use crate::proxy::ProxyServer;
use crate::renderer::{HtmlInput, RenderError};

/// Names and values.
type Pairs = Vec<(String, String)>;

/// What the user wants to go along with the requests of a page.
#[derive(Debug, Clone, Default)]
pub struct PageRequests {
    /// Names and values.
    pub cookies: Vec<(String, String)>,
    /// Names and values, for the page itself.
    pub headers: Vec<(String, String)>,
    /// Send `headers` with everything that the page loads too, wherever from.
    pub repeat_headers: bool,
    /// Username and password.
    pub login: Option<(String, String)>,
    /// What to post to the page.  Empty to get it instead.
    pub post: Vec<PostItem>,
    /// The proxy to send them to.  Without one the engine does what the system says.
    pub proxy: Option<ProxyServer>,
}

impl PageRequests {
    /// Follow the settings of a page.
    pub fn from_settings(load: &LoadPage) -> Self {
        // As in the original, a password means nothing without a name.
        let username = load.username.clone().filter(|name| !name.is_empty());
        let password = load.password.clone().unwrap_or_default();
        Self {
            cookies: load.cookies.clone(),
            headers: load.custom_headers.clone(),
            repeat_headers: load.repeat_custom_headers,
            login: username.map(|name| (name, password)),
            post: load.post.clone(),
            proxy: ProxyServer::from_settings(load),
        }
    }

    /// What that means for one page.
    pub(crate) fn for_page(&self, page: &HtmlInput) -> Result<Requests, RenderError> {
        let invalid = |what: &str, name: &str| {
            Err(RenderError::RenderFailed(format!(
                "{what} {name:?} has a character that cannot be sent"
            )))
        };
        for (name, value) in &self.headers {
            let is_name = |c: char| c.is_ascii_graphic() && !"\"(),/:;<=>?@[\\]{}".contains(c);
            if name.is_empty() || !name.chars().all(is_name) || value.contains(['\r', '\n', '\0']) {
                return invalid("--custom-header", name);
            }
        }
        for (name, value) in &self.cookies {
            let is_wrong = |c: char| c.is_control() || c == ';';
            if name.contains(is_wrong) || name.contains('=') || value.contains(is_wrong) {
                return invalid("--cookie", name);
            }
        }
        let fields = self.post.iter().map(Field::read);
        let fields = fields.collect::<Result<Vec<_>, _>>()?;
        let mut headers: Vec<(String, String)> = Vec::new();
        for (name, value) in &self.headers {
            // Of two with one name the last one counts, as in the original.
            headers.retain(|(other, _)| !other.eq_ignore_ascii_case(name));
            headers.push((name.clone(), value.clone()));
        }
        Ok(Requests {
            hosts: Host::of(page),
            is_local: page.path().is_some(),
            skips_proxy: self.skips_proxy(page),
            cookies: self.cookies.clone(),
            headers,
            repeat_headers: self.repeat_headers,
            login: self.login.clone(),
            // A file cannot be posted to.
            fields: if page.path().is_some() {
                Vec::new()
            } else {
                fields
            },
            proxy: self.proxy.clone(),
        })
    }

    /// Whether a page is from a server that an engine may ask without the proxy.
    fn skips_proxy(&self, page: &HtmlInput) -> bool {
        let (Some(proxy), HtmlInput::Url(url)) = (&self.proxy, page) else {
            return false;
        };
        host_of_url(url).is_some_and(|host| {
            // Some engines never ask a proxy for what is on this machine.
            let is_this_machine = host == "localhost"
                || host.ends_with(".localhost")
                || host == "[::1]"
                || host.parse().is_ok_and(|ip: Ipv4Addr| ip.is_loopback());
            is_this_machine || proxy.bypassed_hosts().contains(&host)
        })
    }
}

/// What goes along with the requests of one page.
#[derive(Debug)]
pub(crate) struct Requests {
    /// Who may get the cookies, the password and the headers.
    pub hosts: Vec<Host>,
    /// Whether the page is a local file.
    pub is_local: bool,
    pub cookies: Vec<(String, String)>,
    /// Whether the page is from a server that may be asked without the proxy.
    skips_proxy: bool,
    /// One for each name.
    pub headers: Vec<(String, String)>,
    pub repeat_headers: bool,
    pub login: Option<(String, String)>,
    fields: Vec<Field>,
    pub proxy: Option<ProxyServer>,
}

impl Requests {
    /// Whether this URL is one of [`Requests::hosts`].
    pub(crate) fn trusts(&self, url: &str) -> bool {
        host_of_url(url).is_some_and(|host| self.hosts.iter().any(|own| own.has(&host)))
    }

    /// Whether an engine has to log in to the proxy before it loads the page, by asking it
    /// for [`crate::proxy::LOGIN_URL`].
    ///
    /// Chromium gives a proxy the password when a page wants it, but not when a picture
    /// from another server than its page does.  Those would be missing without a word when
    /// the page itself does not come through the proxy.
    pub(crate) fn logs_in_to_proxy_first(&self) -> bool {
        let Some(proxy) = &self.proxy else {
            return false;
        };
        // Who cannot log in to one of SOCKS says so.
        let needs_login = proxy.login.is_some() && !proxy.is_socks;
        let needs_servers = !self.hosts.is_empty();
        needs_login && needs_servers && (self.is_local || self.skips_proxy)
    }

    /// What an engine may not do with them, for the user.  `sends_cookies` is whether it
    /// always sends cookies for what a local page loads.
    ///
    /// For a browser, what such a page loads is that of others.  Engines differ in what
    /// they leave out then, also from version to version, and do not say so.
    pub(crate) fn warnings(&self, sends_cookies: bool) -> Vec<String> {
        let proxy = self.proxy.as_ref();
        let mut warnings = proxy.map_or(Vec::new(), ProxyServer::warnings);
        if self.is_local && !self.hosts.is_empty() {
            if !self.cookies.is_empty() && !sends_cookies {
                warnings.push(
                    "what a local page loads from a server may get no cookies of --cookie with \
                     this backend; chrome and qt send them"
                        .into(),
                );
            }
            if self.login.is_some() {
                warnings.push(
                    "what a local page loads from a server may get no password of --password"
                        .into(),
                );
            }
        }
        warnings
    }

    /// For the user, when a server wants another password, or one at all.  The same as
    /// in webkit_render.h.
    pub(crate) fn login_failed(server: &str, is_refused: bool) -> String {
        let what = if is_refused {
            "refused the username or the password"
        } else {
            "wants a username and a password"
        };
        format!("{server} {what}")
    }

    /// The value of a `Cookie` header, if there are any cookies.
    pub(crate) fn cookie_header(&self) -> Option<String> {
        let cookies = self.cookies.iter().map(|(name, value)| {
            if name.is_empty() {
                value.clone()
            } else {
                format!("{name}={value}")
            }
        });
        let cookies: Vec<String> = cookies.collect();
        (!cookies.is_empty()).then(|| cookies.join("; "))
    }

    /// Whether to post to the page.
    pub(crate) fn posts(&self) -> bool {
        !self.fields.is_empty()
    }

    /// What to post to the page at this URL: the headers of the request, with those of
    /// the user, and the content.
    pub(crate) fn post(&self, url: &str) -> Option<(Pairs, Vec<u8>)> {
        let (kind, body) = self.body()?;
        let mut headers = self.headers.clone();
        let is_given = |headers: &[(String, String)], name: &str| {
            let mut names = headers.iter().map(|(name, _)| name);
            names.any(|other| other.eq_ignore_ascii_case(name))
        };
        // As in the original, a type that the user gives is the one of fields without
        // files.
        if kind.starts_with("multipart/") {
            headers.retain(|(name, _)| !name.eq_ignore_ascii_case("Content-Type"));
        }
        if !is_given(&headers, "Content-Type") {
            headers.push(("Content-Type".into(), kind));
        }
        // Some servers take only what comes from a page of their own.
        if !is_given(&headers, "Origin") {
            headers.extend(origin(url).map(|origin| ("Origin".into(), origin)));
        }
        Some((headers, body))
    }

    /// What to post: its type and the content.
    fn body(&self) -> Option<(String, Vec<u8>)> {
        if self.fields.is_empty() {
            return None;
        }
        if self.fields.iter().all(|field| field.file.is_none()) {
            let fields = self.fields.iter().map(|field| {
                let encode = |text| percent_encoding::percent_encode(text, IN_A_FORM).to_string();
                format!("{}={}", encode(field.name.as_bytes()), encode(&field.value))
            });
            let body = fields.collect::<Vec<_>>().join("&").into_bytes();
            return Some(("application/x-www-form-urlencoded".into(), body));
        }
        let boundary = self.boundary();
        let mut body = Vec::new();
        for field in &self.fields {
            let name = quoted(&field.name);
            body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; ").bytes());
            body.extend(format!("name=\"{name}\"").bytes());
            if let Some(file) = &field.file {
                body.extend(format!("; filename=\"{}\"\r\n", quoted(file)).bytes());
                body.extend(b"Content-Type: application/octet-stream");
            }
            body.extend(b"\r\n\r\n");
            body.extend(&field.value);
            body.extend(b"\r\n");
        }
        body.extend(format!("--{boundary}--\r\n").bytes());
        Some((format!("multipart/form-data; boundary={boundary}"), body))
    }

    /// One that is not in what is sent.
    fn boundary(&self) -> String {
        let mut number = 0;
        loop {
            let boundary = format!("----wkhtmltopdf{number:016}");
            let is_in = |field: &Field| {
                let mut parts = field.value.windows(boundary.len());
                parts.any(|part| part == boundary.as_bytes())
            };
            if !self.fields.iter().any(is_in) {
                return boundary;
            }
            number += 1;
        }
    }

    /// A script that posts the same from a page that may run it, for an engine that
    /// cannot be given the content of a request.
    #[cfg(all(has_webkit, target_os = "linux"))]
    pub(crate) fn form_script(&self, url: &str) -> Option<String> {
        use base64::Engine as _;

        if self.fields.is_empty() {
            return None;
        }
        let fields = self.fields.iter().map(|field| {
            let value = base64::engine::general_purpose::STANDARD.encode(&field.value);
            serde_json::json!([field.name, value, field.file])
        });
        let fields = serde_json::Value::from(fields.collect::<Vec<_>>());
        let url = serde_json::Value::from(url);
        let script = include_str!("post_form.js");
        // The function follows a comment.
        Some(format!("(\n{script})({url}, {fields})"))
    }
}

/// What browsers escape in the content of a form.
const IN_A_FORM: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'*')
    .remove(b'-')
    .remove(b'.')
    .remove(b'_');

/// A name between quotes, as browsers write it.
fn quoted(name: &str) -> String {
    name.replace('"', "%22")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

/// A field of a form.
#[derive(Debug)]
struct Field {
    name: String,
    value: Vec<u8>,
    /// The name of the file that the value comes from.
    file: Option<String>,
}

impl Field {
    fn read(item: &PostItem) -> Result<Self, RenderError> {
        let (value, file) = if item.file {
            let content = std::fs::read(&item.value).map_err(|e| {
                RenderError::RenderFailed(format!("could not read {} to post it: {e}", item.value))
            })?;
            let name = std::path::Path::new(&item.value).file_name();
            let name = name.unwrap_or_default().to_string_lossy().into_owned();
            (content, Some(name))
        } else {
            (item.value.clone().into_bytes(), None)
        };
        Ok(Self {
            name: item.name.clone(),
            value,
            file,
        })
    }
}

/// Who may get the cookies and the password.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Host {
    /// In lower case.
    pub name: String,
    /// Whether the hosts below it belong to it: `www.example.com` to `example.com`.
    pub has_others: bool,
}

impl Host {
    /// Those of a page.
    fn of(page: &HtmlInput) -> Vec<Self> {
        let names = match page {
            HtmlInput::Url(url) => host_of_url(url).into_iter().collect(),
            HtmlInput::File(path) | HtmlInput::FileWithQuery(path, _) => {
                // What cannot be read cannot be loaded either.
                let html = std::fs::read(path).unwrap_or_default();
                hosts_in_html(&String::from_utf8_lossy(&html))
            }
        };
        let mut hosts: Vec<Self> = Vec::new();
        for name in names {
            let host = Self::new(&name);
            if !hosts.contains(&host) {
                hosts.push(host);
            }
        }
        hosts
    }

    fn new(name: &str) -> Self {
        // Servers often send visitors from one of these two to the other.
        let without_www = name.strip_prefix("www.").filter(|name| name.contains('.'));
        let name = without_www.unwrap_or(name);
        let is_address = name.starts_with('[') || name.parse::<Ipv4Addr>().is_ok();
        Self {
            name: name.to_owned(),
            has_others: name.contains('.') && !is_address,
        }
    }

    /// As in the domain of a cookie: with a dot before it if it `has_others`.
    #[cfg_attr(not(any(has_webkit, feature = "qt-webkit")), allow(dead_code))]
    pub(crate) fn domain(&self) -> String {
        let dot = if self.has_others { "." } else { "" };
        format!("{dot}{}", self.name)
    }

    fn has(&self, host: &str) -> bool {
        let others = host.strip_suffix(&self.name);
        others.is_some_and(|rest| rest.is_empty() || (self.has_others && rest.ends_with('.')))
    }
}

/// The host of an `http` or `https` URL, in lower case and without the port.
fn host_of_url(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !["http", "https"].contains(&scheme.to_ascii_lowercase().as_str()) {
        return None;
    }
    // Browsers take a backslash for a slash.
    let end = rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let end = match host.find(']') {
        Some(end) if host.starts_with('[') => end + 1,
        _ => host.find(':').unwrap_or(host.len()),
    };
    let host = host[..end].trim_end_matches('.').to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

/// The origin of an `http` or `https` URL, as browsers write it.
fn origin(url: &str) -> Option<String> {
    let host = host_of_url(url)?;
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let end = rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len());
    let port = rest[..end].rsplit_once(':').map_or("", |(_, port)| port);
    let is_port = !port.is_empty() && port.bytes().all(|byte| byte.is_ascii_digit());
    let usual = if scheme == "http" { "80" } else { "443" };
    Some(if is_port && port != usual {
        format!("{scheme}://{host}:{port}")
    } else {
        format!("{scheme}://{host}")
    })
}

/// The hosts of all URLs in a text, besides the one that only names languages.
fn hosts_in_html(html: &str) -> Vec<String> {
    let schemes = html.match_indices("://");
    let hosts = schemes.filter_map(|(at, _)| {
        let start = html[..at].rfind(|c: char| !c.is_ascii_alphabetic());
        let start = start.map_or(0, |start| {
            start + html[start..].chars().next().map_or(0, char::len_utf8)
        });
        let rest = &html[at + 3..];
        let end = rest.find(|c: char| c.is_whitespace() || "\"'<>()`,;".contains(c));
        let host = host_of_url(&html[start..at + 3 + end.unwrap_or(rest.len())]);
        host.filter(|host| host != "www.w3.org")
    });
    hosts.collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, value: &str) -> PostItem {
        PostItem {
            name: name.into(),
            value: value.into(),
            file: false,
        }
    }

    fn for_url(requests: &PageRequests, url: &str) -> Requests {
        let page = HtmlInput::Url(url.into());
        requests.for_page(&page).expect("requests")
    }

    #[test]
    fn chromium_logs_in_to_the_proxy_when_the_page_does_not_come_through_it() {
        let asks_first = |proxy: &str, url: &str| {
            let load = LoadPage {
                proxy: proxy.parse().expect("a proxy"),
                bypass_proxy_for_hosts: vec!["near.example".into()],
                ..LoadPage::default()
            };
            for_url(&PageRequests::from_settings(&load), url).logs_in_to_proxy_first()
        };
        assert!(asks_first("me:secret@proxy", "http://near.example/a"));
        assert!(asks_first("me:secret@proxy", "http://127.0.0.1:8000/a"));
        assert!(!asks_first("me:secret@proxy", "http://far.example/a"));
        assert!(!asks_first("proxy", "http://near.example/a"));
        assert!(!asks_first("none", "http://near.example/a"));
    }

    #[test]
    fn only_the_hosts_of_the_page_are_trusted() {
        let trusts = |page, url| for_url(&PageRequests::default(), page).trusts(url);
        for (page, url) in [
            ("http://example.com/a", "https://example.com:8443/b?c"),
            ("http://example.com", "http://files.example.com/"),
            ("http://www.example.com", "http://Example.com"),
            ("http://localhost:3000/", "http://localhost/"),
            ("http://[::1]:3000/", "http://[::1]/"),
            ("http://me:secret@example.com/", "http://example.com/"),
        ] {
            assert!(trusts(page, url), "{page} {url}");
        }
        for (page, url) in [
            ("http://example.com", "http://notexample.com/"),
            ("http://example.com", "http://example.com.other.net/"),
            ("http://example.com", "http://other.net/example.com"),
            ("http://example.com", "http://other.net\\@example.com/"),
            ("http://example.com", "http://example.com@other.net/"),
            ("http://a.example.com", "http://b.example.com/"),
            ("http://www.com", "http://other.com/"),
            ("http://10.0.0.1", "http://1.10.0.0.1/"),
            ("http://localhost", "http://a.localhost/"),
            ("http://example.com", "ftp://example.com/"),
        ] {
            assert!(!trusts(page, url), "{page} {url}");
        }
    }

    #[test]
    fn a_local_page_trusts_the_hosts_in_its_text() {
        let html = "é<img src=http://a.net/x.png><a href='HTTPS://b.net:8/?c'>\
                    url(http://c.net) xmlns='http://www.w3.org/2000/svg' ftp://d.net \u{e9}http://e.net";
        assert_eq!(hosts_in_html(html), ["a.net", "b.net", "c.net", "e.net"]);
    }

    #[test]
    fn fields_are_posted_as_by_a_form() {
        let post = vec![item("a b", "1+1=2&x"), item("ü", "")];
        let requests = PageRequests {
            post,
            ..PageRequests::default()
        };
        let (kind, body) = for_url(&requests, "http://a/").body().expect("a body");
        assert_eq!(kind, "application/x-www-form-urlencoded");
        assert_eq!(body, b"a%20b=1%2B1%3D2%26x&%C3%BC=");
    }

    #[test]
    fn files_are_posted_as_by_a_form() {
        let directory = tempfile::tempdir().expect("a directory");
        let path = directory.path().join("note.txt");
        let content = b"----wkhtmltopdf0000000000000000\xff";
        std::fs::write(&path, content).expect("write it");
        let file = PostItem {
            file: true,
            ..item("f", path.to_str().expect("a name"))
        };
        let requests = PageRequests {
            post: vec![item("a\"", "1"), file],
            ..PageRequests::default()
        };
        let (kind, body) = for_url(&requests, "http://a/").body().expect("a body");
        let boundary = "----wkhtmltopdf0000000000000001";
        assert_eq!(kind, format!("multipart/form-data; boundary={boundary}"));
        let start = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"a%22\"\r\n\r\n1\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"f\"; \
             filename=\"note.txt\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        );
        let end = format!("\r\n--{boundary}--\r\n");
        assert_eq!(
            body,
            [start.as_bytes(), content, end.as_bytes()].concat(),
            "{}",
            String::from_utf8_lossy(&body)
        );
        std::fs::remove_file(path).expect("remove it");
        let page = HtmlInput::Url("http://a/".into());
        assert!(requests.for_page(&page).is_err());
    }

    #[test]
    fn a_post_comes_from_the_page_itself() {
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        let headers = |url, own| {
            let requests = PageRequests {
                post: vec![item("a", "1")],
                headers: own,
                ..PageRequests::default()
            };
            for_url(&requests, url).post(url).expect("a post").0
        };
        let kind = pair("Content-Type", "application/x-www-form-urlencoded");
        for (url, origin) in [
            ("http://me:x@A.net:80/b:1", "http://a.net"),
            ("https://a.net:80", "https://a.net:80"),
            ("http://[::1]/", "http://[::1]"),
            ("http://[::1]:81?c", "http://[::1]:81"),
        ] {
            let expected = [kind.clone(), pair("Origin", origin)];
            assert_eq!(headers(url, vec![]), expected, "{url}");
        }
        let own = vec![pair("content-type", "text/plain"), pair("origin", "b")];
        assert_eq!(headers("http://a.net/", own.clone()), own);
    }

    #[test]
    fn the_last_header_of_a_name_counts() {
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        let requests = PageRequests {
            headers: vec![pair("X-A", "1"), pair("X-B", "2"), pair("x-a", "3")],
            ..PageRequests::default()
        };
        let headers = for_url(&requests, "http://a/").headers;
        assert_eq!(headers, [pair("X-B", "2"), pair("x-a", "3")]);
    }

    #[test]
    fn what_could_add_a_header_is_an_error() {
        let pair = |a: &str, b: &str| vec![(a.to_owned(), b.to_owned())];
        let page = HtmlInput::Url("http://a/".into());
        for (headers, cookies) in [
            (pair("X-A", "1\r\nX-B: 2"), vec![]),
            (pair("X A", "1"), vec![]),
            (vec![], pair("a", "1\n")),
            (vec![], pair("a", "1; Domain=b")),
        ] {
            let requests = PageRequests {
                headers,
                cookies,
                ..PageRequests::default()
            };
            assert!(requests.for_page(&page).is_err(), "{requests:?}");
        }
    }
}
