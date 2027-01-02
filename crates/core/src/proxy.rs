//! The proxy that a page and what it loads come through: `--proxy` and
//! `--bypass-proxy-for`.

use wkhtmltopdf_settings::{LoadPage, ProxyType};

use crate::requests::Requests;

/// What to ask a proxy for to log in to it: see [`Requests::logs_in_to_proxy_first`].
/// Nobody can have this name (RFC 2606), so the proxy asks nobody for it.
pub(crate) const LOGIN_URL: &str = "http://wkhtmltopdf.invalid/";

/// A proxy to ask for a page and for what it loads.
///
/// It looks up the names of the hosts itself, which every engine leaves to it.  So
/// there is nothing to do for `--proxy-hostname-lookup`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProxyServer {
    /// Whether it talks SOCKS 5, and not HTTP.
    pub is_socks: bool,
    /// A name or an address.  One of IPv6 has no brackets.
    pub host: String,
    pub port: u16,
    /// Username and password.
    pub login: Option<(String, String)>,
    /// The hosts to ask without it, as the user wrote them.
    pub bypass: Vec<String>,
}

impl ProxyServer {
    /// Follow the settings of a page.
    pub fn from_settings(load: &LoadPage) -> Option<Self> {
        let proxy = &load.proxy;
        let username = proxy.username.clone().filter(|name| !name.is_empty());
        let password = proxy.password.clone().unwrap_or_default();
        Some(Self {
            is_socks: match proxy.proxy_type {
                ProxyType::None => return None,
                ProxyType::Http => false,
                ProxyType::Socks5 => true,
            },
            host: proxy.host.clone()?,
            port: proxy.port?,
            login: username.map(|name| (name, password)),
            bypass: load.bypass_proxy_for_hosts.clone(),
        })
    }

    /// Its host and its port.
    pub(crate) fn address(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// Its URL, without the username and the password.
    pub(crate) fn url(&self) -> String {
        let scheme = if self.is_socks { "socks5" } else { "http" };
        format!("{scheme}://{}", self.address())
    }

    /// The hosts to ask without it, in lower case.  One that is an address of IPv6 is in
    /// brackets, as in a URL.
    pub(crate) fn bypassed_hosts(&self) -> Vec<String> {
        self.bypass.iter().filter_map(|host| name(host)).collect()
    }

    /// What of the options has no effect, for the user.
    pub(crate) fn warnings(&self) -> Vec<String> {
        let others = self.bypass.iter().filter(|host| name(host).is_none());
        let warning = |host| {
            format!("--bypass-proxy-for {host:?} has no effect, because that is no name of a host")
        };
        others.map(warning).collect()
    }

    /// Whether it wants another password, or one at all, for a URL or for what a page
    /// without a server loads.  One of SOCKS is not asked.
    ///
    /// This is for when an engine only waits: see `webkit::check`.
    #[cfg(any(test, target_os = "macos"))]
    pub(crate) fn refuses_login(&self, url: &str) -> bool {
        !self.is_socks
            && self.ask_for_tunnel(url).is_ok_and(|answer| {
                let answer = answer.to_ascii_lowercase();
                let is_refused = answer.split(' ').nth(1) == Some("407");
                // There are other ways to give it a password, which an engine may know.
                is_refused
                    && (self.login.is_none() || answer.contains("\nproxy-authenticate: basic"))
            })
    }

    /// What it answers, without a body.
    #[cfg(any(test, target_os = "macos"))]
    fn ask_for_tunnel(&self, url: &str) -> std::io::Result<String> {
        use std::io::{BufRead, BufReader, Error, Write};
        use std::net::{TcpStream, ToSocketAddrs};
        use std::time::Duration;

        use base64::Engine as _;

        let read = |url| {
            let url = url::Url::parse(url).ok()?;
            Some(format!(
                "{}:{}",
                url.host_str()?,
                url.port_or_known_default()?
            ))
        };
        let server = read(url).or_else(|| read(LOGIN_URL)).unwrap_or_default();
        let mut request = format!("CONNECT {server} HTTP/1.1\r\nHost: {server}\r\n");
        if let Some((username, password)) = &self.login {
            let login = format!("{username}:{password}");
            let login = base64::engine::general_purpose::STANDARD.encode(login);
            request += &format!("Proxy-Authorization: Basic {login}\r\n");
        }
        request += "\r\n";

        let patience = Duration::from_secs(5);
        let mut addresses = (self.host.as_str(), self.port).to_socket_addrs()?;
        let connections = addresses.find_map(|ip| TcpStream::connect_timeout(&ip, patience).ok());
        let mut stream = connections.ok_or_else(|| Error::other("no connection"))?;
        stream.set_read_timeout(Some(patience))?;
        stream.write_all(request.as_bytes())?;
        let lines = BufReader::new(stream).lines();
        let lines = lines
            .take(100)
            .take_while(|line| !matches!(line, Ok(line) if line.is_empty()));
        Ok(lines.collect::<Result<Vec<_>, _>>()?.join("\n"))
    }

    /// For the user, when it wants another password, or one at all.
    pub(crate) fn login_failed(&self, is_refused: bool) -> String {
        Requests::login_failed(&format!("the proxy {}", self.address()), is_refused)
    }
}

/// The name of a host as in a URL, if it is one.  Patterns such as `*.example.com` mean
/// nothing to the original, and what they mean to an engine differs.
fn name(host: &str) -> Option<String> {
    let host = if host.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    let name = url::Host::parse(&host).ok()?.to_string();
    let is_name = !name.starts_with('.') && !name.contains(['*', ',', ';']);
    is_name.then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proxy(text: &str, bypass: &[&str]) -> Option<ProxyServer> {
        ProxyServer::from_settings(&LoadPage {
            proxy: text.parse().expect("a proxy"),
            bypass_proxy_for_hosts: bypass.iter().map(|host| host.to_string()).collect(),
            ..LoadPage::default()
        })
    }

    #[test]
    fn the_settings_are_followed() {
        assert_eq!(ProxyServer::from_settings(&LoadPage::default()), None);
        assert_eq!(proxy("none", &["a"]), None);

        let http = proxy("me:s@cret@proxy:3128", &[]).expect("a proxy");
        assert_eq!(http.url(), "http://proxy:3128");
        assert_eq!(http.login, Some(("me".into(), "s@cret".into())));

        let socks = proxy("socks5://[::1]", &[]).expect("a proxy");
        assert_eq!(socks.url(), "socks5://[::1]:1080");
        assert_eq!(socks.login, None);
    }

    #[test]
    fn what_is_no_host_cannot_be_bypassed() {
        let hosts = [
            "Example.com",
            "bücher.example",
            "::1",
            "[::1]",
            "1.2.3.4",
            "*.example.com",
            ".example.com",
            "a;b",
            "<local>",
            "example.com:80",
            "http://a",
            "",
        ];
        let proxy = proxy("proxy", &hosts).expect("a proxy");
        let names = [
            "example.com",
            "xn--bcher-kva.example",
            "[::1]",
            "[::1]",
            "1.2.3.4",
        ];
        assert_eq!(proxy.bypassed_hosts(), names);
        assert_eq!(proxy.warnings().len(), hosts.len() - names.len());
        assert!(proxy.warnings()[0].contains("*.example.com"));
    }

    #[test]
    fn a_proxy_says_whether_it_takes_the_password() {
        use std::io::{BufRead, BufReader, Write};

        // It wants `me:secret`, in the way that it is told.
        let refuses = |login: &str, scheme: &'static str, url: &str| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
            let address = listener.local_addr().expect("its address");
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().expect("a connection");
                let lines = BufReader::new(&stream)
                    .lines()
                    .map(|line| line.expect("a line"));
                let lines: Vec<_> = lines.take_while(|line| !line.is_empty()).collect();
                let login = "Proxy-Authorization: Basic bWU6c2VjcmV0";
                let answer = if lines.iter().any(|line| line == login) {
                    "HTTP/1.1 200 OK\r\n\r\n".into()
                } else {
                    format!("HTTP/1.1 407 No\r\nProxy-Authenticate: {scheme} realm=x\r\n\r\n")
                };
                stream.write_all(answer.as_bytes()).expect("an answer");
                lines[0].clone()
            });
            let proxy = proxy(&format!("{login}{address}"), &[]).expect("a proxy");
            (proxy.refuses_login(url), server.join().expect("a request"))
        };

        let page = "https://[::1]/a";
        let asked = "CONNECT [::1]:443 HTTP/1.1".to_owned();
        assert_eq!(refuses("me:secret@", "Basic", page), (false, asked.clone()));
        assert_eq!(refuses("me:wrong@", "Basic", page), (true, asked.clone()));
        assert_eq!(refuses("me:wrong@", "Digest", page), (false, asked));
        let asked = "CONNECT wkhtmltopdf.invalid:80 HTTP/1.1".to_owned();
        assert_eq!(refuses("", "Digest", "file:///a.html"), (true, asked));
    }
}
