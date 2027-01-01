use clap::Parser;
use wkhtmltopdf_settings::{LogLevel, PostItem, Proxy};

/// Builds with Qt WebEngine use it unless told otherwise.
const DEFAULT_BACKEND: &str = if cfg!(feature = "qt-webkit") {
    "qt"
} else {
    "webkit"
};

/// Convert an HTML page into an image.
///
/// Usage: wkhtmltoimage \[OPTIONS\] \<URL|file\> \<output\>
#[derive(Parser, Debug)]
#[command(
    name = "wkhtmltoimage",
    version,
    about = "Convert HTML to an image using Webkit",
    long_about = "Converts an HTML page into a PNG, JPEG, BMP, or SVG image."
)]
pub struct Cli {
    // -----------------------------------------------------------------------
    // Backend selection
    // -----------------------------------------------------------------------
    /// Rendering backend: qt (Qt WebEngine, in builds with the qt-webkit feature), webkit (native WebKit), chrome (headless Chrome), or printpdf (pure Rust).
    #[arg(long, value_name = "backend", value_parser = ["qt", "webkit", "chrome", "printpdf"], default_value = DEFAULT_BACKEND)]
    pub backend: String,

    // -----------------------------------------------------------------------
    // Output format
    // -----------------------------------------------------------------------
    /// Output format [default: the extension of the output file; jpg for stdout].
    #[arg(long, short = 'f', value_name = "format", ignore_case = true,
          value_parser = ["png", "jpg", "jpeg", "bmp", "svg"])]
    pub format: Option<String>,

    // -----------------------------------------------------------------------
    // Viewport / size
    // -----------------------------------------------------------------------
    /// Set viewport width [default: 1024].
    #[arg(long, value_name = "width")]
    pub width: Option<i32>,

    /// Set viewport height (0 means auto-detect) [default: 0].
    #[arg(long, value_name = "height")]
    pub height: Option<i32>,

    // -----------------------------------------------------------------------
    // Quality / DPI
    // -----------------------------------------------------------------------
    /// Output image quality (JPEG only, 1–100) [default: 94].
    #[arg(long, value_name = "integer")]
    pub quality: Option<i32>,

    /// Change DPI explicitly [default: 96].
    #[arg(long, value_name = "dpi")]
    pub dpi: Option<i32>,

    // -----------------------------------------------------------------------
    // Background
    // -----------------------------------------------------------------------
    /// Render a transparent background (PNG only).
    #[arg(long, overrides_with = "no_transparent")]
    pub transparent: bool,

    /// Do not render a transparent background \[default\].
    #[arg(long = "no-transparent", overrides_with = "transparent")]
    pub no_transparent: bool,

    // -----------------------------------------------------------------------
    // Crop settings
    // -----------------------------------------------------------------------
    /// Left edge of the crop rectangle.
    #[arg(long, value_name = "x")]
    pub crop_x: Option<i32>,

    /// Top edge of the crop rectangle.
    #[arg(long, value_name = "y")]
    pub crop_y: Option<i32>,

    /// Width of the crop rectangle (0 = full width).
    #[arg(long, value_name = "width")]
    pub crop_w: Option<i32>,

    /// Height of the crop rectangle (0 = full height).
    #[arg(long, value_name = "height")]
    pub crop_h: Option<i32>,

    // -----------------------------------------------------------------------
    // Smart width
    // -----------------------------------------------------------------------
    /// Enable intelligent viewport width adjustment [default: enabled].
    #[arg(long = "enable-smart-width", overrides_with = "disable_smart_width")]
    pub enable_smart_width: bool,

    /// Disable intelligent viewport width adjustment.
    #[arg(long = "disable-smart-width", overrides_with = "enable_smart_width")]
    pub disable_smart_width: bool,

    // -----------------------------------------------------------------------
    // Load options (subset)
    // -----------------------------------------------------------------------
    /// HTTP Authentication username.
    #[arg(long, value_name = "username")]
    pub username: Option<String>,

    /// HTTP Authentication password.
    #[arg(long, value_name = "password")]
    pub password: Option<String>,

    /// Set an additional cookie (repeatable).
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

    /// Add an additional post field (repeatable).
    #[arg(long, value_names = ["name", "value"], num_args = 2)]
    pub post: Vec<String>,

    /// Post a file (repeatable).
    #[arg(long, value_names = ["name", "path"], num_args = 2)]
    pub post_file: Vec<String>,

    /// Use a proxy.
    #[arg(long, value_name = "proxy")]
    pub proxy: Option<Proxy>,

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

    /// Wait some milliseconds for JavaScript to finish [default: 200].
    #[arg(long, value_name = "msec")]
    pub javascript_delay: Option<u32>,

    /// Run this additional javascript after the page is done loading (repeatable).
    #[arg(long, value_name = "js")]
    pub run_script: Vec<String>,

    /// Wait until window.status is equal to this string before rendering page.
    #[arg(long, value_name = "window-status")]
    pub window_status: Option<String>,

    /// Do not allow web pages to run JavaScript.
    #[arg(long = "disable-javascript", overrides_with = "enable_javascript")]
    pub disable_javascript: bool,

    /// Allow web pages to run JavaScript [default: enabled].
    #[arg(long = "enable-javascript", overrides_with = "disable_javascript")]
    pub enable_javascript: bool,

    /// Set the default text encoding, for input.
    #[arg(long, value_name = "encoding")]
    pub encoding: Option<String>,

    /// Do load or print images [default: enabled].
    #[arg(long, overrides_with = "no_images")]
    pub images: bool,

    /// Do not load or print images.
    #[arg(long = "no-images", overrides_with = "images")]
    pub no_images: bool,

    /// Minimum font size.
    #[arg(long, value_name = "int")]
    pub minimum_font_size: Option<i32>,

    /// Specify a user style sheet, to load with every page.
    #[arg(long, value_name = "path")]
    pub user_style_sheet: Option<String>,

    /// Do not allow a local page to use other local files, unless allowed with --allow.
    #[arg(
        long = "disable-local-file-access",
        overrides_with = "enable_local_file_access"
    )]
    pub disable_local_file_access: bool,

    /// Allow a local page to use other local files [default: enabled, unless --allow is given].
    #[arg(
        long = "enable-local-file-access",
        overrides_with = "disable_local_file_access"
    )]
    pub enable_local_file_access: bool,

    /// Allow local pages to use this file, or the files in this folder, and no others (repeatable).
    #[arg(long, value_name = "path")]
    pub allow: Vec<String>,

    /// Set log level to: none, error, warn, info or debug [default: warn].
    #[arg(long, value_name = "level")]
    pub log_level: Option<LogLevel>,

    /// Be less verbose (sets log level to none).
    #[arg(long, short = 'q')]
    pub quiet: bool,

    // -----------------------------------------------------------------------
    // Positional: input URL/file and output path
    // -----------------------------------------------------------------------
    /// Input HTML URL or file path; - for stdin.
    #[arg(required = true, value_name = "URL|file")]
    pub input: String,

    /// Output image file path.
    #[arg(required = true, value_name = "output")]
    pub output: String,
}

fn main() {
    let cli = Cli::parse();

    use wkhtmltopdf_core::Converter;
    use wkhtmltopdf_image::ImageConverter;
    use wkhtmltopdf_settings::{CropSettings, ImageGlobal, RenderBackend};

    let mut settings = ImageGlobal {
        page: Some(cli.input.clone()),
        output: Some(cli.output.clone()),
        ..Default::default()
    };

    if let Some(f) = cli.format {
        settings.format = Some(f);
    }
    if let Some(w) = cli.width {
        settings.screen_width = Some(w);
    }
    if let Some(h) = cli.height {
        settings.screen_height = Some(h);
    }
    if let Some(q) = cli.quality {
        settings.quality = q;
    }
    if let Some(d) = cli.dpi {
        settings.dpi = Some(d);
    }
    if cli.transparent {
        settings.transparent = true;
    }
    if cli.disable_smart_width {
        settings.smart_width = false;
    }

    // Crop
    let mut crop = CropSettings::default();
    if let Some(x) = cli.crop_x {
        crop.left = x;
    }
    if let Some(y) = cli.crop_y {
        crop.top = y;
    }
    if let Some(w) = cli.crop_w {
        crop.width = w;
    }
    if let Some(h) = cli.crop_h {
        crop.height = h;
    }
    settings.crop = crop;

    // Log level
    if cli.quiet {
        settings.log_level = LogLevel::None;
    } else if let Some(level) = cli.log_level {
        settings.log_level = level;
    }

    // Load settings
    if let Some(u) = cli.username {
        settings.load_page.username = Some(u);
    }
    if let Some(p) = cli.password {
        settings.load_page.password = Some(p);
    }
    if let Some(ms) = cli.javascript_delay {
        settings.load_page.js_delay = ms;
    }
    settings.load_page.run_script = cli.run_script;
    settings.load_page.window_status = cli.window_status;
    if cli.disable_javascript {
        settings.web.enable_javascript = false;
    }
    settings.web.default_encoding = cli.encoding;
    settings.web.load_images = !cli.no_images;
    settings.web.minimum_font_size = cli.minimum_font_size;
    settings.web.user_style_sheet = cli.user_style_sheet;
    for pair in cli.cookie.chunks(2) {
        if pair.len() == 2 {
            settings
                .load_page
                .cookies
                .push((pair[0].clone(), pair[1].clone()));
        }
    }
    for pair in cli.custom_header.chunks(2) {
        if pair.len() == 2 {
            settings
                .load_page
                .custom_headers
                .push((pair[0].clone(), pair[1].clone()));
        }
    }
    settings.load_page.repeat_custom_headers = cli.custom_header_propagation;
    for (items, file) in [(&cli.post, false), (&cli.post_file, true)] {
        for pair in items.chunks_exact(2) {
            settings.load_page.post.push(PostItem {
                name: pair[0].clone(),
                value: pair[1].clone(),
                file,
            });
        }
    }
    if let Some(proxy) = &cli.proxy {
        settings.load_page.proxy = proxy.clone();
    }
    if cli.no_ssl_verify_peer {
        settings.load_page.ssl_verify_peer = false;
    }
    if cli.no_ssl_verify_host {
        settings.load_page.ssl_verify_host = false;
    }

    // As in the original, --allow means nothing when every file is allowed.
    if !cli.enable_local_file_access {
        settings.load_page.block_local_file_access =
            cli.disable_local_file_access || !cli.allow.is_empty();
        settings.load_page.allowed = cli.allow;
    }

    let backend = RenderBackend::from_name(&cli.backend).expect("clap knows the names");

    let converter = ImageConverter::with_backend(settings, backend);
    let shows_warnings = converter.settings().log_level >= LogLevel::Warn;
    let show = |warnings: Vec<String>| {
        for warning in warnings.iter().filter(|_| shows_warnings) {
            eprintln!("Warning: {warning}");
        }
    };
    show(converter.warnings());
    let bytes = match converter.convert() {
        Ok(b) => b,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    };
    show(converter.page_warnings());

    if let Err(e) = wkhtmltopdf_core::io::write_document(&cli.output, &bytes) {
        eprintln!("error writing output file '{}': {e}", cli.output);
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(args).expect("argument parsing failed")
    }

    #[test]
    fn minimal_invocation() {
        let cli = parse(&["wkhtmltoimage", "input.html", "output.png"]);
        assert_eq!(cli.input, "input.html");
        assert_eq!(cli.output, "output.png");
    }

    #[test]
    fn format_option() {
        let cli = parse(&["wkhtmltoimage", "--format", "jpg", "in.html", "out.jpg"]);
        assert_eq!(cli.format.as_deref(), Some("jpg"));
    }

    #[test]
    fn width_height() {
        let cli = parse(&[
            "wkhtmltoimage",
            "--width",
            "800",
            "--height",
            "600",
            "in.html",
            "out.png",
        ]);
        assert_eq!(cli.width, Some(800));
        assert_eq!(cli.height, Some(600));
    }

    #[test]
    fn quality_dpi() {
        let cli = parse(&[
            "wkhtmltoimage",
            "--quality",
            "80",
            "--dpi",
            "150",
            "in.html",
            "out.jpg",
        ]);
        assert_eq!(cli.quality, Some(80));
        assert_eq!(cli.dpi, Some(150));
    }

    #[test]
    fn transparent_flag() {
        let cli = parse(&["wkhtmltoimage", "--transparent", "in.html", "out.png"]);
        assert!(cli.transparent);
    }

    #[test]
    fn crop_options() {
        let cli = parse(&[
            "wkhtmltoimage",
            "--crop-x",
            "10",
            "--crop-y",
            "20",
            "--crop-w",
            "100",
            "--crop-h",
            "200",
            "in.html",
            "out.png",
        ]);
        assert_eq!(cli.crop_x, Some(10));
        assert_eq!(cli.crop_y, Some(20));
        assert_eq!(cli.crop_w, Some(100));
        assert_eq!(cli.crop_h, Some(200));
    }

    #[test]
    fn disable_smart_width() {
        let cli = parse(&[
            "wkhtmltoimage",
            "--disable-smart-width",
            "in.html",
            "out.png",
        ]);
        assert!(cli.disable_smart_width);
    }

    #[test]
    fn invalid_format_fails() {
        assert!(
            Cli::try_parse_from(["wkhtmltoimage", "--format", "gif", "in.html", "out.gif"])
                .is_err()
        );
    }

    #[test]
    fn missing_output_fails() {
        assert!(Cli::try_parse_from(["wkhtmltoimage", "input.html"]).is_err());
    }

    #[test]
    fn no_ssl_verify_peer_flag() {
        let cli = parse(&[
            "wkhtmltoimage",
            "--no-ssl-verify-peer",
            "in.html",
            "out.png",
        ]);
        assert!(cli.no_ssl_verify_peer);
    }

    #[test]
    fn no_ssl_verify_host_flag() {
        let cli = parse(&[
            "wkhtmltoimage",
            "--no-ssl-verify-host",
            "in.html",
            "out.png",
        ]);
        assert!(cli.no_ssl_verify_host);
    }

    #[test]
    fn proxy_flag() {
        let cli = parse(&[
            "wkhtmltoimage",
            "--proxy",
            "http://proxy:3128",
            "in.html",
            "out.png",
        ]);
        assert_eq!(cli.proxy.unwrap().to_string(), "http://proxy:3128");
    }

    // -----------------------------------------------------------------------
    // Log level flags
    // -----------------------------------------------------------------------

    #[test]
    fn quiet_flag() {
        let cli = parse(&["wkhtmltoimage", "-q", "in.html", "out.png"]);
        assert!(cli.quiet);
    }

    #[test]
    fn log_level_option() {
        let cli = parse(&["wkhtmltoimage", "--log-level", "info", "in.html", "out.png"]);
        assert_eq!(cli.log_level, Some(LogLevel::Info));
    }

    #[test]
    fn invalid_log_level_fails() {
        assert!(Cli::try_parse_from([
            "wkhtmltoimage",
            "--log-level",
            "verbose",
            "in.html",
            "out.png"
        ])
        .is_err());
    }

    // -----------------------------------------------------------------------
    // JavaScript flags
    // -----------------------------------------------------------------------

    #[test]
    fn disable_javascript_flag() {
        let cli = parse(&[
            "wkhtmltoimage",
            "--disable-javascript",
            "in.html",
            "out.png",
        ]);
        assert!(cli.disable_javascript);
    }

    #[test]
    fn javascript_delay_option() {
        let cli = parse(&[
            "wkhtmltoimage",
            "--javascript-delay",
            "500",
            "in.html",
            "out.png",
        ]);
        assert_eq!(cli.javascript_delay, Some(500));
    }

    // -----------------------------------------------------------------------
    // Authentication options
    // -----------------------------------------------------------------------

    #[test]
    fn username_and_password() {
        let cli = parse(&[
            "wkhtmltoimage",
            "--username",
            "admin",
            "--password",
            "secret",
            "in.html",
            "out.png",
        ]);
        assert_eq!(cli.username.as_deref(), Some("admin"));
        assert_eq!(cli.password.as_deref(), Some("secret"));
    }

    // -----------------------------------------------------------------------
    // Cookie and custom header options
    // -----------------------------------------------------------------------

    #[test]
    fn cookie_option() {
        let cli = parse(&[
            "wkhtmltoimage",
            "--cookie",
            "session",
            "abc123",
            "in.html",
            "out.png",
        ]);
        assert_eq!(cli.cookie, vec!["session", "abc123"]);
    }

    #[test]
    fn custom_header_option() {
        let cli = parse(&[
            "wkhtmltoimage",
            "--custom-header",
            "X-Auth",
            "token",
            "in.html",
            "out.png",
        ]);
        assert_eq!(cli.custom_header, vec!["X-Auth", "token"]);
    }

    // -----------------------------------------------------------------------
    // All supported format values
    // -----------------------------------------------------------------------

    #[test]
    fn all_valid_formats() {
        for fmt in &["png", "jpg", "jpeg", "bmp", "svg"] {
            let cli = parse(&["wkhtmltoimage", "--format", fmt, "in.html", "out"]);
            assert_eq!(cli.format.as_deref(), Some(*fmt));
        }
    }

    // -----------------------------------------------------------------------
    // Smart width toggle
    // -----------------------------------------------------------------------

    #[test]
    fn enable_smart_width_flag() {
        let cli = parse(&[
            "wkhtmltoimage",
            "--enable-smart-width",
            "in.html",
            "out.png",
        ]);
        assert!(cli.enable_smart_width);
        assert!(!cli.disable_smart_width);
    }

    #[test]
    fn smart_width_last_flag_wins() {
        // --enable-smart-width followed by --disable-smart-width: disable wins
        let cli = parse(&[
            "wkhtmltoimage",
            "--enable-smart-width",
            "--disable-smart-width",
            "in.html",
            "out.png",
        ]);
        assert!(cli.disable_smart_width);
        assert!(!cli.enable_smart_width);
    }
}
