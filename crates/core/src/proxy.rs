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
}
