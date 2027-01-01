//! Requests that no browser engine makes.

use std::time::Duration;

use wkhtmltopdf_settings::LoadPage;

use crate::proxy::ProxyServer;

/// Make requests through the proxy of a page, and as strict about certificates.
pub fn agent(load: &LoadPage) -> Result<ureq::Agent, String> {
    // ureq's `disable_verification` disables the full TLS handshake check
    // (both certificate chain and hostname matching) as a single flag.  We
    // therefore disable verification when *either* ssl_verify_peer or
    // ssl_verify_host is turned off, since partial verification is not
    // supported by the underlying TLS backend.
    let disable_tls_verify = !load.ssl_verify_peer || !load.ssl_verify_host;
    let tls_config = ureq::tls::TlsConfig::builder()
        .disable_verification(disable_tls_verify)
        .build();

    let mut builder = ureq::Agent::config_builder().tls_config(tls_config);

    if let Some(server) = ProxyServer::from_settings(load) {
        let protocol = if server.is_socks {
            // The one of the two that leaves it to the proxy to look up names.
            ureq::ProxyProtocol::Socks5h
        } else {
            ureq::ProxyProtocol::Http
        };
        let host = if server.host.contains(':') {
            format!("[{}]", server.host)
        } else {
            server.host.clone()
        };
        let mut proxy = ureq::Proxy::builder(protocol).host(&host).port(server.port);
        if let Some((username, password)) = &server.login {
            proxy = proxy.username(username).password(password);
        }
        for host in server.bypassed_hosts() {
            proxy = proxy.no_proxy(&host);
        }
        let proxy = proxy.build();
        let proxy = proxy.map_err(|e| format!("no proxy at {}: {e}", server.url()))?;
        builder = builder.proxy(Some(proxy));
    }

    Ok(builder.build().new_agent())
}

/// Get a text, and the URL that it is from in the end.
pub(crate) fn get_text(url: &str, load: &LoadPage) -> Result<(String, String), String> {
    use ureq::ResponseExt;

    let request = agent(load)?.get(url).config();
    let request = request
        .timeout_global(Some(Duration::from_secs(60)))
        .build();
    let mut response = request.call().map_err(|e| e.to_string())?;
    let url = response.get_uri().to_string();
    let body = response.body_mut().read_to_vec();
    let body = body.map_err(|e| e.to_string())?;
    Ok((String::from_utf8_lossy(&body).into_owned(), url))
}
