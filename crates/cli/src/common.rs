//! The options that `wkhtmltopdf` and `wkhtmltoimage` share.

use clap::Args;
use wkhtmltopdf_settings::{
    LoadErrorHandling, LoadPage, LogLevel, PostItem, Proxy, RenderBackend, Web,
};

/// Builds with Qt WebEngine use it unless told otherwise.
const DEFAULT_BACKEND: &str = if cfg!(feature = "qt-webkit") {
    "qt"
} else {
    "webkit"
};

/// Which engine loads and shows pages, and how.
#[derive(Args, Debug)]
pub struct CommonOptions {
    /// Rendering backend: qt (Qt WebEngine, in builds with the qt-webkit feature), webkit (native WebKit), chrome (headless Chrome), or printpdf (pure Rust).
    #[arg(long, value_name = "backend", value_parser = ["qt", "webkit", "chrome", "printpdf"], default_value = DEFAULT_BACKEND)]
    pub backend: String,

    /// Read and write cookies from and to the supplied cookie jar file.
    #[arg(long, value_name = "path")]
    pub cookie_jar: Option<String>,

    /// Set log level to: none, error, warn, info or debug [default: warn].
    #[arg(long, value_name = "level")]
    pub log_level: Option<LogLevel>,

    /// Be less verbose (sets log level to none).
    #[arg(long, short = 'q')]
    pub quiet: bool,

    /// Use the X server (some plugins and other stuff might not work without X11).
    #[arg(long)]
    pub use_xserver: bool,

    /// Allow local pages to use this file, or the files in this folder, and no others (repeatable).
    #[arg(long, value_name = "path")]
    pub allow: Vec<String>,

    /// Bypass proxy for host (repeatable).
    #[arg(long, value_name = "value")]
    pub bypass_proxy_for: Vec<String>,

    /// Web cache directory.
    #[arg(long, value_name = "path")]
    pub cache_dir: Option<String>,

    /// Use this SVG file when rendering unchecked checkboxes.
    #[arg(long, value_name = "path")]
    pub checkbox_svg: Option<String>,

    /// Use this SVG file when rendering checked checkboxes.
    #[arg(long, value_name = "path")]
    pub checkbox_checked_svg: Option<String>,

    /// Set an additional cookie (repeatable), value should be url encoded.
    #[arg(long, value_names = ["name", "value"], num_args = 2)]
    pub cookie: Vec<String>,

    /// Set an additional HTTP header (repeatable).
    #[arg(long, value_names = ["name", "value"], num_args = 2)]
    pub custom_header: Vec<String>,

    /// Add HTTP headers specified by --custom-header for each resource request.
    #[arg(long, overrides_with = "no_custom_header_propagation")]
    pub custom_header_propagation: bool,

    /// Do not add HTTP headers specified by --custom-header for each resource request.
    #[arg(
        long = "no-custom-header-propagation",
        overrides_with = "custom_header_propagation"
    )]
    pub no_custom_header_propagation: bool,

    /// Show javascript debugging output.
    #[arg(long, overrides_with = "no_debug_javascript")]
    pub debug_javascript: bool,

    /// Do not show javascript debugging output [default: disabled].
    #[arg(long = "no-debug-javascript", overrides_with = "debug_javascript")]
    pub no_debug_javascript: bool,

    /// Set the default text encoding, for input.
    #[arg(long, value_name = "encoding")]
    pub encoding: Option<String>,

    /// Do load or print images [default: enabled].
    #[arg(long, overrides_with = "no_images")]
    pub images: bool,

    /// Do not load or print images.
    #[arg(long = "no-images", overrides_with = "images")]
    pub no_images: bool,

    /// Do not allow web pages to run javascript.
    #[arg(
        long = "disable-javascript",
        short = 'n',
        overrides_with = "enable_javascript"
    )]
    pub disable_javascript: bool,

    /// Do allow web pages to run javascript [default: enabled].
    #[arg(long = "enable-javascript", overrides_with = "disable_javascript")]
    pub enable_javascript: bool,

    /// Wait some milliseconds for javascript finish [default: 200].
    #[arg(long, value_name = "msec")]
    pub javascript_delay: Option<u32>,

    /// Specify how to handle pages that fail to load: abort, ignore or skip [default: abort].
    #[arg(long, value_name = "handler", value_parser = ["abort", "ignore", "skip"])]
    pub load_error_handling: Option<String>,

    /// Specify how to handle media files that fail to load: abort, ignore or skip [default: ignore].
    #[arg(long, value_name = "handler", value_parser = ["abort", "ignore", "skip"])]
    pub load_media_error_handling: Option<String>,

    /// Do not allowed conversion of a local file to read in other local files, unless explicitly allowed with --allow.
    #[arg(
        long = "disable-local-file-access",
        overrides_with = "enable_local_file_access"
    )]
    pub disable_local_file_access: bool,

    /// Allowed conversion of a local file to read in other local files [default: enabled, unless --allow is given].
    #[arg(
        long = "enable-local-file-access",
        overrides_with = "disable_local_file_access"
    )]
    pub enable_local_file_access: bool,

    /// Minimum font size [default: none].
    #[arg(long, value_name = "int")]
    pub minimum_font_size: Option<i32>,

    /// HTTP Authentication password.
    #[arg(long, value_name = "password")]
    pub password: Option<String>,

    /// Enable installed plugins (plugins will likely not work).
    #[arg(long = "enable-plugins", overrides_with = "disable_plugins")]
    pub enable_plugins: bool,

    /// Disable installed plugins [default: disabled].
    #[arg(long = "disable-plugins", overrides_with = "enable_plugins")]
    pub disable_plugins: bool,

    /// Add an additional post field (repeatable).
    #[arg(long, value_names = ["name", "value"], num_args = 2)]
    pub post: Vec<String>,

    /// Post a file (repeatable).
    #[arg(long, value_names = ["name", "path"], num_args = 2)]
    pub post_file: Vec<String>,

    /// Use a proxy.
    #[arg(long, short = 'p', value_name = "proxy")]
    pub proxy: Option<Proxy>,

    /// Do lookups for hostnames through the proxy.
    #[arg(long, overrides_with = "no_proxy_hostname_lookup")]
    pub proxy_hostname_lookup: bool,

    /// Do not do lookups for hostnames through the proxy [default: disabled].
    #[arg(
        long = "no-proxy-hostname-lookup",
        overrides_with = "proxy_hostname_lookup"
    )]
    pub no_proxy_hostname_lookup: bool,

    /// Verify the SSL peer certificate [default: enabled].
    #[arg(long = "ssl-verify-peer", overrides_with = "no_ssl_verify_peer")]
    pub ssl_verify_peer: bool,

    /// Do not verify the SSL peer certificate (insecure).
    #[arg(long = "no-ssl-verify-peer", overrides_with = "ssl_verify_peer")]
    pub no_ssl_verify_peer: bool,

    /// Verify the SSL certificate hostname [default: enabled].
    #[arg(long = "ssl-verify-host", overrides_with = "no_ssl_verify_host")]
    pub ssl_verify_host: bool,

    /// Do not verify the SSL certificate hostname (insecure).
    #[arg(long = "no-ssl-verify-host", overrides_with = "ssl_verify_host")]
    pub no_ssl_verify_host: bool,

    /// Use this SVG file when rendering unchecked radiobuttons.
    #[arg(long, value_name = "path")]
    pub radiobutton_svg: Option<String>,

    /// Use this SVG file when rendering checked radiobuttons.
    #[arg(long, value_name = "path")]
    pub radiobutton_checked_svg: Option<String>,

    /// Run this additional javascript after the page is done loading (repeatable).
    #[arg(long, value_name = "js")]
    pub run_script: Vec<String>,

    /// Path to the ssl client cert public key in OpenSSL PEM format.
    #[arg(long, value_name = "path")]
    pub ssl_crt_path: Option<String>,

    /// Password to ssl client cert private key.
    #[arg(long, value_name = "password")]
    pub ssl_key_password: Option<String>,

    /// Path to ssl client cert private key in OpenSSL PEM format.
    #[arg(long, value_name = "path")]
    pub ssl_key_path: Option<String>,

    /// Stop slow running javascripts [default: enabled].
    #[arg(long, overrides_with = "no_stop_slow_scripts")]
    pub stop_slow_scripts: bool,

    /// Do not stop slow running javascripts.
    #[arg(long = "no-stop-slow-scripts", overrides_with = "stop_slow_scripts")]
    pub no_stop_slow_scripts: bool,

    /// Specify a user style sheet, to load with every page.
    #[arg(long, value_name = "url")]
    pub user_style_sheet: Option<String>,

    /// HTTP Authentication username.
    #[arg(long, value_name = "username")]
    pub username: Option<String>,

    /// Wait until window.status is equal to this string before rendering page.
    #[arg(long, value_name = "window-status")]
    pub window_status: Option<String>,

    /// Use this zoom factor [default: 1].
    #[arg(long, value_name = "float")]
    pub zoom: Option<f64>,
}

impl CommonOptions {
    pub fn backend(&self) -> RenderBackend {
        RenderBackend::from_name(&self.backend).expect("clap knows the names")
    }

    pub fn log_level(&self) -> LogLevel {
        if self.quiet {
            LogLevel::None
        } else {
            self.log_level.unwrap_or_default()
        }
    }

    /// Put the options that are given in the settings of a page.
    pub fn apply(&self, web: &mut Web, load: &mut LoadPage) {
        web.load_images = !self.no_images;
        web.enable_javascript = !self.disable_javascript;
        web.enable_plugins = self.enable_plugins;
        web.minimum_font_size = self.minimum_font_size;
        web.default_encoding = self.encoding.clone();
        web.user_style_sheet = self.user_style_sheet.clone();

        load.username = self.username.clone();
        load.password = self.password.clone();
        load.client_ssl_key_path = self.ssl_key_path.clone();
        load.client_ssl_key_password = self.ssl_key_password.clone();
        load.client_ssl_crt_path = self.ssl_crt_path.clone();
        load.ssl_verify_peer = !self.no_ssl_verify_peer;
        load.ssl_verify_host = !self.no_ssl_verify_host;
        if let Some(msec) = self.javascript_delay {
            load.js_delay = msec;
        }
        load.window_status = self.window_status.clone();
        load.run_script = self.run_script.clone();
        load.debug_javascript = self.debug_javascript;
        load.stop_slow_scripts = !self.no_stop_slow_scripts;
        if let Some(zoom) = self.zoom {
            load.zoom = zoom;
        }

        load.cookies = pairs(&self.cookie);
        load.custom_headers = pairs(&self.custom_header);
        load.repeat_custom_headers = self.custom_header_propagation;
        load.post.clear();
        for (items, file) in [(&self.post, false), (&self.post_file, true)] {
            let items = pairs(items).into_iter();
            load.post
                .extend(items.map(|(name, value)| PostItem { name, value, file }));
        }

        if let Some(proxy) = &self.proxy {
            load.proxy = proxy.clone();
        }
        load.proxy_hostname_lookup = self.proxy_hostname_lookup;
        load.bypass_proxy_for_hosts = self.bypass_proxy_for.clone();
        load.cache_dir = self.cache_dir.clone();

        if let Some(handler) = &self.load_error_handling {
            load.load_error_handling = error_handling(handler);
        }
        if let Some(handler) = &self.load_media_error_handling {
            load.media_load_error_handling = error_handling(handler);
        }

        // As in the original, --allow means nothing when every file is allowed.
        if !self.enable_local_file_access {
            load.block_local_file_access = self.disable_local_file_access || !self.allow.is_empty();
            load.allowed = self.allow.clone();
        }

        load.checkbox_svg = self.checkbox_svg.clone();
        load.checkbox_checked_svg = self.checkbox_checked_svg.clone();
        load.radiobutton_svg = self.radiobutton_svg.clone();
        load.radiobutton_checked_svg = self.radiobutton_checked_svg.clone();
    }
}

fn error_handling(handler: &str) -> LoadErrorHandling {
    match handler {
        "abort" => LoadErrorHandling::Abort,
        "skip" => LoadErrorHandling::Skip,
        "ignore" => LoadErrorHandling::Ignore,
        _ => unreachable!("clap knows the names"),
    }
}

/// The names and values of an option that takes both.  Clap gives them in one
/// list, and always in twos.
pub fn pairs(items: &[String]) -> Vec<(String, String)> {
    let pairs = items.chunks_exact(2);
    pairs
        .map(|pair| (pair[0].clone(), pair[1].clone()))
        .collect()
}
