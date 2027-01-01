//! Requests that no browser engine makes.

use std::time::Duration;

use wkhtmltopdf_settings::{LoadPage, ProxyType};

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

    if load.proxy.proxy_type != ProxyType::None {
        let proxy_url = load.proxy.to_string();
        let proxy = ureq::Proxy::new(&proxy_url)
            .map_err(|e| format!("invalid proxy URL '{proxy_url}': {e}"))?;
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
