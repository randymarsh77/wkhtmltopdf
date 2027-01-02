use clap::{CommandFactory, Parser};
use wkhtmltopdf_cli::{CommonOptions, Help};
use wkhtmltopdf_image::ImageConverter;
use wkhtmltopdf_settings::{CropSettings, ImageGlobal};

/// Convert an HTML page into an image.
///
/// Usage: wkhtmltoimage \[OPTIONS\] \<URL|file\> \<output\>
#[derive(Parser, Debug)]
#[command(
    name = "wkhtmltoimage",
    version,
    disable_help_flag = true,
    about = "Convert HTML to an image using Webkit",
    override_usage = "wkhtmltoimage [OPTION]... <input file> <output file>",
    long_about = "Converts an HTML page into a PNG, JPEG, BMP, or SVG image."
)]
pub struct Cli {
    #[command(flatten)]
    pub help: Help,

    #[command(flatten)]
    pub common: CommonOptions,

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

    /// Do not render a transparent background [default: disabled].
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
    // Positional: input URL/file and output path
    // -----------------------------------------------------------------------
    /// Input HTML URL or file path; - for stdin.
    #[arg(required_unless_present = "Help", value_name = "URL|file")]
    pub input: Option<String>,

    /// Output image file path; - for stdout.
    #[arg(required_unless_present = "Help", value_name = "output")]
    pub output: Option<String>,
}

fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    let cli: Cli = wkhtmltopdf_cli::parse(&args).unwrap_or_else(|e| wkhtmltopdf_cli::exit(&e));
    if let Some(text) = cli.help.text(&mut Cli::command()) {
        wkhtmltopdf_cli::show(&text);
    }

    let settings = build_settings(&cli);
    let output = settings.output.clone().expect("clap asks for it");
    let converter = ImageConverter::with_backend(settings, cli.common.backend());
    let done = wkhtmltopdf_cli::convert(&converter, cli.common.log_level(), &output);
    if let Ok(Some(message)) | Err(message) = done {
        eprintln!("{message}");
        std::process::exit(1);
    }
}

fn build_settings(cli: &Cli) -> ImageGlobal {
    let defaults = ImageGlobal::default();
    let mut settings = ImageGlobal {
        page: cli.input.clone(),
        output: cli.output.clone(),
        format: cli.format.clone(),
        screen_width: cli.width,
        screen_height: cli.height,
        quality: cli.quality.unwrap_or(defaults.quality),
        dpi: cli.dpi,
        transparent: cli.transparent,
        smart_width: !cli.disable_smart_width,
        use_graphics: cli.common.use_xserver,
        log_level: cli.common.log_level(),
        crop: CropSettings {
            left: cli.crop_x.unwrap_or_default(),
            top: cli.crop_y.unwrap_or_default(),
            width: cli.crop_w.unwrap_or_default(),
            height: cli.crop_h.unwrap_or_default(),
        },
        ..defaults
    };
    settings.load_global.cookie_jar = cli.common.cookie_jar.clone();
    cli.common.apply(&mut settings.web, &mut settings.load_page);
    settings
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use wkhtmltopdf_settings::LogLevel;

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(args).expect("argument parsing failed")
    }

    #[test]
    fn minimal_invocation() {
        let cli = parse(&["wkhtmltoimage", "input.html", "output.png"]);
        assert_eq!(cli.input.as_deref(), Some("input.html"));
        assert_eq!(cli.output.as_deref(), Some("output.png"));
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
        assert!(cli.common.no_ssl_verify_peer);
    }

    #[test]
    fn no_ssl_verify_host_flag() {
        let cli = parse(&[
            "wkhtmltoimage",
            "--no-ssl-verify-host",
            "in.html",
            "out.png",
        ]);
        assert!(cli.common.no_ssl_verify_host);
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
        assert_eq!(cli.common.proxy.unwrap().to_string(), "http://proxy:3128");
    }

    // -----------------------------------------------------------------------
    // Log level flags
    // -----------------------------------------------------------------------

    #[test]
    fn quiet_flag() {
        let cli = parse(&["wkhtmltoimage", "-q", "in.html", "out.png"]);
        assert!(cli.common.quiet);
    }

    #[test]
    fn log_level_option() {
        let cli = parse(&["wkhtmltoimage", "--log-level", "info", "in.html", "out.png"]);
        assert_eq!(cli.common.log_level, Some(LogLevel::Info));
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
        assert!(cli.common.disable_javascript);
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
        assert_eq!(cli.common.javascript_delay, Some(500));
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
        assert_eq!(cli.common.username.as_deref(), Some("admin"));
        assert_eq!(cli.common.password.as_deref(), Some("secret"));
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
        assert_eq!(cli.common.cookie, vec!["session", "abc123"]);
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
        assert_eq!(cli.common.custom_header, vec!["X-Auth", "token"]);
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
