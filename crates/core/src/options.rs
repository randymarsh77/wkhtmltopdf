//! Which command line options each rendering engine follows.
//!
//! An option the user gave and the engine does not follow is reported, never
//! dropped silently.  So the engines list what they follow, not what they do
//! not: whatever is missing from a list is reported.
//!
//! Options are given when the setting behind them differs from its default, so
//! that this works for the C library too.  It cannot tell an option that asks
//! for the default from one that was not given.

use wkhtmltopdf_settings::{LoadErrorHandling, LoadPage, ProxyType, RenderBackend, Web};

/// The names of the options that are given.
pub fn given_options<const N: usize>(options: [(&'static str, bool); N]) -> Vec<&'static str> {
    options
        .into_iter()
        .filter_map(|(option, given)| given.then_some(option))
        .collect()
}

/// The given options for loading and showing a page.
///
/// `--disable-javascript` is not among them, because every engine follows it.  A
/// warning that one does not would come with the damage done.  Neither are
/// `--disable-local-file-access` and `--allow`, for the same reason: see
/// [`crate::file_access`].
pub fn given_page_options(web: &Web, load: &LoadPage) -> Vec<&'static str> {
    given_options([
        (
            "--bypass-proxy-for",
            !load.bypass_proxy_for_hosts.is_empty(),
        ),
        ("--cache-dir", load.cache_dir.is_some()),
        (
            "--checkbox-checked-svg",
            load.checkbox_checked_svg.is_some(),
        ),
        ("--checkbox-svg", load.checkbox_svg.is_some()),
        ("--cookie", !load.cookies.is_empty()),
        ("--custom-header", !load.custom_headers.is_empty()),
        ("--custom-header-propagation", load.repeat_custom_headers),
        ("--debug-javascript", load.debug_javascript),
        (
            "--disable-smart-shrinking",
            !web.enable_intelligent_shrinking,
        ),
        ("--enable-plugins", web.enable_plugins),
        ("--encoding", web.default_encoding.is_some()),
        (
            "--javascript-delay",
            load.js_delay != LoadPage::default().js_delay,
        ),
        (
            "--load-error-handling",
            load.load_error_handling != LoadErrorHandling::Abort,
        ),
        (
            "--load-media-error-handling",
            load.media_load_error_handling != LoadErrorHandling::Ignore,
        ),
        ("--minimum-font-size", web.minimum_font_size.is_some()),
        ("--no-background", !web.background),
        ("--no-images", !web.load_images),
        ("--no-ssl-verify-host", !load.ssl_verify_host),
        ("--no-ssl-verify-peer", !load.ssl_verify_peer),
        ("--no-stop-slow-scripts", !load.stop_slow_scripts),
        ("--post", load.post.iter().any(|item| !item.file)),
        ("--post-file", load.post.iter().any(|item| item.file)),
        ("--print-media-type", load.print_media_type),
        ("--proxy", load.proxy.proxy_type != ProxyType::None),
        ("--proxy-hostname-lookup", load.proxy_hostname_lookup),
        (
            "--radiobutton-checked-svg",
            load.radiobutton_checked_svg.is_some(),
        ),
        ("--radiobutton-svg", load.radiobutton_svg.is_some()),
        ("--run-script", !load.run_script.is_empty()),
        (
            "--ssl-crt-path, --ssl-key-path",
            load.client_ssl_key_path.is_some()
                || load.client_ssl_key_password.is_some()
                || load.client_ssl_crt_path.is_some(),
        ),
        ("--user-style-sheet", web.user_style_sheet.is_some()),
        (
            "--username, --password",
            load.username.is_some() || load.password.is_some(),
        ),
        ("--window-status", load.window_status.is_some()),
        ("--zoom", load.zoom != 1.0),
    ])
}

/// The options of [`given_page_options`] that an engine follows, whether it
/// makes a PDF or a picture.
pub fn followed_page_options(backend: RenderBackend) -> &'static [&'static str] {
    match backend {
        RenderBackend::Chrome => &[
            "--bypass-proxy-for",
            "--cookie",
            "--custom-header",
            "--custom-header-propagation",
            "--encoding",
            "--javascript-delay",
            "--load-error-handling",
            "--load-media-error-handling",
            "--minimum-font-size",
            "--no-background",
            "--no-images",
            "--post",
            "--post-file",
            "--proxy",
            "--proxy-hostname-lookup",
            "--run-script",
            "--user-style-sheet",
            "--username, --password",
            "--window-status",
        ],
        // It sends the headers with the page only.
        RenderBackend::Webkit => &[
            "--bypass-proxy-for",
            "--cookie",
            "--custom-header",
            "--encoding",
            "--javascript-delay",
            "--load-error-handling",
            "--load-media-error-handling",
            "--minimum-font-size",
            "--no-background",
            "--no-images",
            "--post",
            "--post-file",
            "--proxy",
            "--proxy-hostname-lookup",
            "--run-script",
            "--user-style-sheet",
            "--username, --password",
            "--window-status",
        ],
        // What `HeadlessRenderer::from_settings` takes over.
        RenderBackend::Qt => &[
            "--cookie",
            "--custom-header",
            "--custom-header-propagation",
            "--debug-javascript",
            "--enable-plugins",
            "--encoding",
            "--javascript-delay",
            "--load-error-handling",
            "--load-media-error-handling",
            "--minimum-font-size",
            "--no-background",
            "--no-images",
            "--post",
            "--post-file",
            "--proxy",
            "--proxy-hostname-lookup",
            "--run-script",
            "--user-style-sheet",
            "--username, --password",
            "--window-status",
        ],
        // It loads the page itself.
        RenderBackend::Printpdf => &[
            "--bypass-proxy-for",
            "--cookie",
            "--custom-header",
            "--no-ssl-verify-host",
            "--no-ssl-verify-peer",
            "--proxy",
            "--proxy-hostname-lookup",
            "--username, --password",
        ],
    }
}

/// A message for each given option of a page that an engine follows in part only.
pub fn partly_followed_warnings(backend: RenderBackend, load: &LoadPage) -> Vec<String> {
    let unseen = match backend {
        RenderBackend::Qt => "style sheets of other servers",
        RenderBackend::Webkit if cfg!(target_os = "macos") => "local style sheets",
        _ => return Vec::new(),
    };
    let is_given = load.media_load_error_handling != LoadErrorHandling::Ignore;
    let message = format!(
        "--load-media-error-handling misses pictures that do not load in {unseen} with this \
         backend"
    );
    is_given.then_some(message).into_iter().collect()
}

/// A message for each given option that is not followed.
pub fn ignored_option_warnings(mut given: Vec<&str>, followed: &[&[&str]]) -> Vec<String> {
    given.retain(|option| !followed.iter().any(|list| list.contains(option)));
    given.sort_unstable();
    given.dedup();
    given
        .iter()
        .map(|option| format!("{option} has no effect with this backend"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BACKENDS: [RenderBackend; 4] = [
        RenderBackend::Chrome,
        RenderBackend::Printpdf,
        RenderBackend::Qt,
        RenderBackend::Webkit,
    ];

    #[test]
    fn defaults_are_not_given() {
        let given = given_page_options(&Web::default(), &LoadPage::default());
        assert!(given.is_empty(), "{given:?}");
    }

    #[test]
    fn engines_follow_options_that_exist() {
        let web = Web {
            background: false,
            load_images: false,
            minimum_font_size: Some(9),
            default_encoding: Some("utf-8".into()),
            user_style_sheet: Some("style.css".into()),
            enable_plugins: true,
            ..Web::default()
        };
        let load = LoadPage {
            username: Some("me".into()),
            js_delay: 0,
            load_error_handling: LoadErrorHandling::Skip,
            media_load_error_handling: LoadErrorHandling::Skip,
            window_status: Some("ready".into()),
            custom_headers: vec![("a".into(), "b".into())],
            cookies: vec![("a".into(), "b".into())],
            repeat_custom_headers: true,
            post: [false, true]
                .map(|file| wkhtmltopdf_settings::PostItem {
                    file,
                    ..Default::default()
                })
                .into(),
            debug_javascript: true,
            proxy: wkhtmltopdf_settings::Proxy {
                proxy_type: ProxyType::Http,
                ..Default::default()
            },
            bypass_proxy_for_hosts: vec!["a".into()],
            proxy_hostname_lookup: true,
            run_script: vec!["1".into()],
            ssl_verify_peer: false,
            ssl_verify_host: false,
            ..LoadPage::default()
        };
        let given = given_page_options(&web, &load);
        for backend in BACKENDS {
            for option in followed_page_options(backend) {
                assert!(given.contains(option), "{backend:?}: {option}");
            }
        }
    }

    #[test]
    fn what_is_not_followed_is_reported_once() {
        let given = vec!["--zoom", "--post", "--zoom", "--proxy"];
        assert_eq!(
            ignored_option_warnings(given, &[&["--proxy"], &[]]),
            [
                "--post has no effect with this backend",
                "--zoom has no effect with this backend"
            ]
        );
    }
}
