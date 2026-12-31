mod objects;

use clap::Parser;
use objects::{Kind, ObjectArgs, TOC_OPTIONS};
use wkhtmltopdf_settings::{LogLevel, Orientation, PageSize, Proxy, UnitReal};

/// Builds with Qt WebEngine use it unless told otherwise.
const DEFAULT_BACKEND: &str = if cfg!(feature = "qt-webkit") {
    "qt"
} else {
    "webkit"
};

/// Convert one or more HTML pages into a PDF document.
///
/// Usage: wkhtmltopdf \[OPTION\]... \[OBJECT \[OPTION\]...\]... \<output file\>
///
/// Any option that is not explicitly provided keeps its built-in default.
/// The last one counts of an option that is given again, also as its --no-*
/// variant.  Which object an option is for is found out in [`objects`].
#[derive(Parser, Debug)]
#[command(
    name = "wkhtmltopdf",
    version,
    about = "Convert HTML to PDF using Webkit",
    args_override_self = true,
    override_usage = "wkhtmltopdf [OPTION]... [OBJECT [OPTION]...]... <output file>",
    long_about = "Converts one or more HTML pages into a PDF document.\n\
                  \n\
                  The document consists of one or more objects, in this order:\n\
                  \n  \
                  [page] <input file>  a page\n  \
                  cover <input file>   a page without header and footer, that is not\n                       \
                  in the table of contents and the outline\n  \
                  toc                  a table of contents\n\
                  \n\
                  Options before the first object are for all objects, and those after \
                  an object are for that object only. Options for the whole document, \
                  such as the paper size and the margins, can be in both places. The \
                  output file comes last. An input file or the output file can be -, \
                  for stdin or stdout."
)]
pub struct Cli {
    // -----------------------------------------------------------------------
    // Global options
    // -----------------------------------------------------------------------
    /// Rendering backend: qt (Qt WebEngine, in builds with the qt-webkit feature), webkit (native WebKit), chrome (headless Chrome), or printpdf (pure Rust).
    #[arg(long, value_name = "backend", value_parser = ["qt", "webkit", "chrome", "printpdf"], default_value = DEFAULT_BACKEND)]
    pub backend: String,

    /// Collate when printing multiple copies (default: enabled).
    #[arg(long, overrides_with = "no_collate")]
    pub collate: bool,

    /// Do not collate when printing multiple copies.
    #[arg(long = "no-collate", overrides_with = "collate")]
    pub no_collate: bool,

    /// Read and write cookies from and to the supplied cookie jar file.
    #[arg(long, value_name = "path")]
    pub cookie_jar: Option<String>,

    /// Number of copies to print into the PDF file [default: 1].
    #[arg(long, value_name = "number")]
    pub copies: Option<u32>,

    /// Change the DPI explicitly (this has no effect on X11 based systems) [default: 96].
    #[arg(long, value_name = "dpi")]
    pub dpi: Option<i32>,

    /// PDF will be generated in grayscale.
    #[arg(long, short = 'g')]
    pub grayscale: bool,

    /// When embedding images scale them down to this DPI [default: 600].
    #[arg(long, value_name = "dpi")]
    pub image_dpi: Option<i32>,

    /// When jpeg compressing images use this quality [default: 94].
    #[arg(long, value_name = "integer")]
    pub image_quality: Option<i32>,

    /// Set log level to: none, error, warn, info or debug [default: warn].
    #[arg(long, value_name = "level")]
    pub log_level: Option<LogLevel>,

    /// Generates lower quality pdf/ps. Useful to shrink the result document space.
    #[arg(long, short = 'l')]
    pub lowquality: bool,

    /// Set the bottom page margin [default: 10mm, or room for --footer-html].
    #[arg(long, short = 'B', value_name = "unitreal")]
    pub margin_bottom: Option<UnitReal>,

    /// Set the left page margin [default: 10mm].
    #[arg(long, short = 'L', value_name = "unitreal")]
    pub margin_left: Option<UnitReal>,

    /// Set the right page margin [default: 10mm].
    #[arg(long, short = 'R', value_name = "unitreal")]
    pub margin_right: Option<UnitReal>,

    /// Set the top page margin [default: 10mm, or room for --header-html].
    #[arg(long, short = 'T', value_name = "unitreal")]
    pub margin_top: Option<UnitReal>,

    /// Set orientation to Landscape or Portrait (default Portrait).
    #[arg(long, short = 'O', value_name = "orientation")]
    pub orientation: Option<Orientation>,

    /// Page height.
    #[arg(long, value_name = "unitreal")]
    pub page_height: Option<UnitReal>,

    /// Set paper size to: A4, Letter, etc. [default: A4].
    #[arg(long, short = 's', value_name = "size")]
    pub page_size: Option<PageSize>,

    /// Page width.
    #[arg(long, value_name = "unitreal")]
    pub page_width: Option<UnitReal>,

    /// Do not use lossless compression on pdf objects.
    #[arg(long = "no-pdf-compression")]
    pub no_pdf_compression: bool,

    /// Be less verbose (sets log level to none).
    #[arg(long, short = 'q')]
    pub quiet: bool,

    /// The title of the generated pdf file (The title of the first document is used if not specified).
    #[arg(long, value_name = "text")]
    pub title: Option<String>,

    /// Use the X server (some plugins and other stuff might not work without X11).
    #[arg(long)]
    pub use_xserver: bool,

    /// Set viewport size if you are rendering a highly dynamic page e.g. 1280x1024.
    #[arg(long, value_name = "size")]
    pub viewport_size: Option<String>,

    /// Dump the default TOC xsl style sheet to stdout.
    #[arg(long)]
    pub dump_default_toc_xsl: bool,

    /// Dump the outline to a file.
    #[arg(long, value_name = "file")]
    pub dump_outline: Option<String>,

    /// Put an outline into the pdf [default: enabled].
    #[arg(long, overrides_with = "no_outline")]
    pub outline: bool,

    /// Do not put an outline into the pdf.
    #[arg(long = "no-outline", overrides_with = "outline")]
    pub no_outline: bool,

    /// Set the depth of the outline [default: 4].
    #[arg(long, value_name = "level")]
    pub outline_depth: Option<u32>,

    /// Set the starting page number [default: 0].
    #[arg(long, value_name = "offset")]
    pub page_offset: Option<i32>,

    /// Resolve relative external links into absolute links [default: enabled].
    #[arg(long, overrides_with = "no_resolve_relative_links")]
    pub resolve_relative_links: bool,

    /// Do not resolve relative external links into absolute links.
    #[arg(
        long = "no-resolve-relative-links",
        overrides_with = "resolve_relative_links"
    )]
    pub no_resolve_relative_links: bool,

    // -----------------------------------------------------------------------
    // Page object options (applied to all page objects)
    // -----------------------------------------------------------------------
    /// Allow local pages to use this file, or the files in this folder, and no others (repeatable).
    #[arg(long, value_name = "path")]
    pub allow: Vec<String>,

    /// Do print background [default: enabled].
    #[arg(long, overrides_with = "no_background")]
    pub background: bool,

    /// Do not print background.
    #[arg(long = "no-background", overrides_with = "background")]
    pub no_background: bool,

    /// Bypass proxy for host (repeatable).
    #[arg(long, value_name = "value")]
    pub bypass_proxy_for: Vec<String>,

    /// Web cache directory.
    #[arg(long, value_name = "path")]
    pub cache_dir: Option<String>,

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

    /// Do not show javascript debugging output \[default\].
    #[arg(long = "no-debug-javascript", overrides_with = "debug_javascript")]
    pub no_debug_javascript: bool,

    /// Set the default text encoding, for input.
    #[arg(long, value_name = "encoding")]
    pub encoding: Option<String>,

    /// Do not make links to remote web pages.
    #[arg(
        long = "disable-external-links",
        overrides_with = "enable_external_links"
    )]
    pub disable_external_links: bool,

    /// Make links to remote web pages [default: enabled].
    #[arg(
        long = "enable-external-links",
        overrides_with = "disable_external_links"
    )]
    pub enable_external_links: bool,

    /// Turn HTML form fields into pdf form fields.
    #[arg(long = "enable-forms", overrides_with = "disable_forms")]
    pub enable_forms: bool,

    /// Do not turn HTML form fields into pdf form fields \[default\].
    #[arg(long = "disable-forms", overrides_with = "enable_forms")]
    pub disable_forms: bool,

    /// Do load or print images [default: enabled].
    #[arg(long, overrides_with = "no_images")]
    pub images: bool,

    /// Do not load or print images.
    #[arg(long = "no-images", overrides_with = "images")]
    pub no_images: bool,

    /// Do not make local links [default: enabled].
    #[arg(
        long = "disable-internal-links",
        overrides_with = "enable_internal_links"
    )]
    pub disable_internal_links: bool,

    /// Make local links [default: enabled].
    #[arg(
        long = "enable-internal-links",
        overrides_with = "disable_internal_links"
    )]
    pub enable_internal_links: bool,

    /// Do not allow web pages to run javascript.
    #[arg(long = "disable-javascript", overrides_with = "enable_javascript")]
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

    /// Do not include the page in the table of contents and outlines.
    #[arg(long = "exclude-from-outline", overrides_with = "include_in_outline")]
    pub exclude_from_outline: bool,

    /// Include the page in the table of contents and outlines [default: enabled].
    #[arg(long = "include-in-outline", overrides_with = "exclude_from_outline")]
    pub include_in_outline: bool,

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

    /// Use print media-type instead of screen.
    #[arg(long, overrides_with = "no_print_media_type")]
    pub print_media_type: bool,

    /// Do not use print media-type instead of screen [default: disabled].
    #[arg(long = "no-print-media-type", overrides_with = "print_media_type")]
    pub no_print_media_type: bool,

    /// Use a proxy.
    #[arg(long, value_name = "proxy")]
    pub proxy: Option<Proxy>,

    /// Do lookups for hostnames through the proxy.
    #[arg(long, overrides_with = "no_proxy_hostname_lookup")]
    pub proxy_hostname_lookup: bool,

    /// Do not lookups for hostnames through the proxy \[default\].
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

    /// Run this additional javascript after the page is done loading (repeatable).
    #[arg(long, value_name = "js")]
    pub run_script: Vec<String>,

    /// Disable the intelligent shrinking strategy used by WebKit that makes the pixel/dpi ratio non-constant.
    #[arg(
        long = "disable-smart-shrinking",
        overrides_with = "enable_smart_shrinking"
    )]
    pub disable_smart_shrinking: bool,

    /// Enable the intelligent shrinking strategy used by WebKit [default: enabled].
    #[arg(
        long = "enable-smart-shrinking",
        overrides_with = "disable_smart_shrinking"
    )]
    pub enable_smart_shrinking: bool,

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

    /// Disable the TOC back-link from each header.
    #[arg(
        long = "disable-toc-back-links",
        overrides_with = "enable_toc_back_links"
    )]
    pub disable_toc_back_links: bool,

    /// Enable the TOC back-link from each header [default: enabled].
    #[arg(
        long = "enable-toc-back-links",
        overrides_with = "disable_toc_back_links"
    )]
    pub enable_toc_back_links: bool,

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

    // -----------------------------------------------------------------------
    // Header options
    // -----------------------------------------------------------------------
    /// Centered header text.
    #[arg(long, value_name = "text")]
    pub header_center: Option<String>,

    /// Set header font name [default: Arial].
    #[arg(long, value_name = "name")]
    pub header_font_name: Option<String>,

    /// Set header font size [default: 12].
    #[arg(long, value_name = "size")]
    pub header_font_size: Option<i32>,

    /// Adds a html header; the URL/path of the document.
    #[arg(long, value_name = "url")]
    pub header_html: Option<String>,

    /// Left-aligned header text.
    #[arg(long, value_name = "text")]
    pub header_left: Option<String>,

    /// Display line below the header.
    #[arg(long, overrides_with = "no_header_line")]
    pub header_line: bool,

    /// Do not display line below the header [default: no line].
    #[arg(long = "no-header-line", overrides_with = "header_line")]
    pub no_header_line: bool,

    /// Right-aligned header text.
    #[arg(long, value_name = "text")]
    pub header_right: Option<String>,

    /// Spacing between header and content in mm [default: 0].
    #[arg(long, value_name = "real")]
    pub header_spacing: Option<f32>,

    // -----------------------------------------------------------------------
    // Footer options
    // -----------------------------------------------------------------------
    /// Centered footer text.
    #[arg(long, value_name = "text")]
    pub footer_center: Option<String>,

    /// Set footer font name [default: Arial].
    #[arg(long, value_name = "name")]
    pub footer_font_name: Option<String>,

    /// Set footer font size [default: 12].
    #[arg(long, value_name = "size")]
    pub footer_font_size: Option<i32>,

    /// Adds a html footer; the URL/path of the document.
    #[arg(long, value_name = "url")]
    pub footer_html: Option<String>,

    /// Left-aligned footer text.
    #[arg(long, value_name = "text")]
    pub footer_left: Option<String>,

    /// Display line above the footer.
    #[arg(long, overrides_with = "no_footer_line")]
    pub footer_line: bool,

    /// Do not display line above the footer [default: no line].
    #[arg(long = "no-footer-line", overrides_with = "footer_line")]
    pub no_footer_line: bool,

    /// Right-aligned footer text.
    #[arg(long, value_name = "text")]
    pub footer_right: Option<String>,

    /// Spacing between footer and content in mm [default: 0].
    #[arg(long, value_name = "real")]
    pub footer_spacing: Option<f32>,

    // -----------------------------------------------------------------------
    // TOC options
    // -----------------------------------------------------------------------
    /// Insert a Table of Contents before the first object; toc puts it anywhere.
    #[arg(long)]
    pub toc: bool,

    /// The deepest headings in the toc, such as 2 for <h2> [default: all].
    #[arg(long, value_name = "level", help_heading = TOC_OPTIONS)]
    pub toc_depth: Option<u32>,

    /// Use dotted lines in the toc [default: enabled].
    #[arg(long, overrides_with = "disable_dotted_lines", help_heading = TOC_OPTIONS)]
    pub enable_dotted_lines: bool,

    /// Do not use dotted lines in the toc.
    #[arg(long, overrides_with = "enable_dotted_lines", help_heading = TOC_OPTIONS)]
    pub disable_dotted_lines: bool,

    /// The header text of the toc [default: "Table of Contents"].
    #[arg(long, value_name = "text", help_heading = TOC_OPTIONS)]
    pub toc_header_text: Option<String>,

    /// Do not link from the toc to sections.
    #[arg(long = "disable-toc-links", overrides_with = "enable_toc_links", help_heading = TOC_OPTIONS)]
    pub disable_toc_links: bool,

    /// Link from toc to sections [default: enabled].
    #[arg(long = "enable-toc-links", overrides_with = "disable_toc_links", help_heading = TOC_OPTIONS)]
    pub enable_toc_links: bool,

    /// For each level of headings in the toc indent by this amount [default: 1em].
    #[arg(long, value_name = "indentation", help_heading = TOC_OPTIONS)]
    pub toc_level_indentation: Option<String>,

    /// For each level of headings in the toc the font is scaled by this factor [default: 0.8].
    #[arg(long, value_name = "shrink", help_heading = TOC_OPTIONS)]
    pub toc_text_size_shrink: Option<f32>,

    /// Use the supplied xsl style sheet for printing the table of contents.
    #[arg(long, value_name = "file", help_heading = TOC_OPTIONS)]
    pub xsl_style_sheet: Option<String>,

    // -----------------------------------------------------------------------
    // Replace option
    // -----------------------------------------------------------------------
    /// Replace \[name\] with value in headers and footers (repeatable).
    #[arg(long, value_names = ["name", "value"], num_args = 2)]
    pub replace: Vec<String>,

    // -----------------------------------------------------------------------
    // Positional arguments
    // -----------------------------------------------------------------------
    /// The objects, and then the output file.
    #[arg(value_name = "OBJECT|file")]
    pub names: Vec<String>,
}

fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    // The options for the whole document can be anywhere.
    let cli = objects::parse_all(&args).unwrap_or_else(|e| e.exit());

    // --dump-default-toc-xsl: print the default XSL stylesheet and exit.
    if cli.dump_default_toc_xsl {
        print!("{}", wkhtmltopdf_pdf::default_toc_xsl(&Default::default()));
        return;
    }

    let objects = objects::parse_objects(&args).unwrap_or_else(|e| e.exit());
    let output = objects.output;

    // Build global settings from CLI flags.
    let global = build_global(&cli);

    // Select rendering backend.
    let backend =
        wkhtmltopdf_settings::RenderBackend::from_name(&cli.backend).expect("clap knows the names");

    let mut converter = wkhtmltopdf_pdf::PdfConverter::with_backend(global, backend);
    for object in &objects.objects {
        converter.add_object(build_object(object));
    }

    // Run the conversion.
    use wkhtmltopdf_core::Converter;
    let shows_warnings = converter.global().log_level >= LogLevel::Warn;
    let show = |warnings: Vec<String>| {
        for warning in warnings.iter().filter(|_| shows_warnings) {
            eprintln!("Warning: {warning}");
        }
    };
    show(converter.warnings());
    let pdf_bytes = match converter.convert() {
        Ok(bytes) => bytes,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    };
    show(converter.page_warnings());

    // Write output file.
    if let Err(e) = wkhtmltopdf_core::io::write_document(&output, &pdf_bytes) {
        eprintln!("error writing output file '{output}': {e}");
        std::process::exit(1);
    }
}

/// Build [`wkhtmltopdf_settings::PdfGlobal`] from the parsed CLI arguments.
fn build_global(cli: &Cli) -> wkhtmltopdf_settings::PdfGlobal {
    use wkhtmltopdf_settings::{ColorMode, PdfGlobal, PrintResolution};

    let mut g = PdfGlobal::default();

    // Paper size / dimensions
    if let Some(size) = cli.page_size {
        g.size.page_size = size;
    }
    g.size.width = cli.page_width.clone();
    g.size.height = cli.page_height.clone();

    // Orientation
    if let Some(orientation) = cli.orientation {
        g.orientation = orientation;
    }

    // Color mode
    if cli.grayscale {
        g.color_mode = ColorMode::Grayscale;
    }
    if cli.lowquality {
        g.resolution = PrintResolution::ScreenResolution;
    }
    if cli.use_xserver {
        g.use_graphics = true;
    }

    // DPI
    if let Some(dpi) = cli.dpi {
        g.dpi = Some(dpi);
    }
    if let Some(q) = cli.image_quality {
        g.image_quality = q;
    }
    if let Some(d) = cli.image_dpi {
        g.image_dpi = d;
    }

    // Copies / collate
    if let Some(c) = cli.copies {
        g.copies = c;
    }
    if cli.no_collate {
        g.collate = false;
    } else if cli.collate {
        g.collate = true;
    }

    // Log level
    if cli.quiet {
        g.log_level = LogLevel::None;
    } else if let Some(level) = cli.log_level {
        g.log_level = level;
    }

    // Margins
    g.margin.top = cli.margin_top.clone();
    g.margin.bottom = cli.margin_bottom.clone();
    for (side, given) in [
        (&mut g.margin.right, &cli.margin_right),
        (&mut g.margin.left, &cli.margin_left),
    ] {
        if let Some(given) = given {
            *side = given.clone();
        }
    }

    // Compression
    if cli.no_pdf_compression {
        g.use_compression = false;
    }

    // Outline
    if cli.no_outline {
        g.outline = false;
    } else if cli.outline {
        g.outline = true;
    }
    if let Some(d) = cli.outline_depth {
        g.outline_depth = d;
    }
    if let Some(ref f) = cli.dump_outline {
        g.dump_outline = Some(f.clone());
    }

    // Links
    if cli.no_resolve_relative_links {
        g.resolve_relative_links = false;
    }

    // Page offset
    if let Some(o) = cli.page_offset {
        g.page_offset = o;
    }

    // Metadata
    if let Some(ref t) = cli.title {
        g.document_title = Some(t.clone());
    }

    // Viewport
    if let Some(ref v) = cli.viewport_size {
        g.viewport_size = Some(v.clone());
    }

    // Load settings
    if let Some(ref c) = cli.cookie_jar {
        g.load.cookie_jar = Some(c.clone());
    }

    g
}

/// Build the [`wkhtmltopdf_settings::PdfObject`] of an object on the command line.
fn build_object(object: &ObjectArgs) -> wkhtmltopdf_settings::PdfObject {
    use wkhtmltopdf_settings::HeaderFooter;

    let mut obj = build_options(&object.options);
    match &object.kind {
        Kind::Page(page) => obj.page = Some(page.clone()),
        Kind::Cover(page) => {
            obj.page = Some(page.clone());
            // As in the original, whatever its options say.
            obj.header = HeaderFooter::default();
            obj.footer = HeaderFooter::default();
            obj.include_in_outline = false;
        }
        // The converter makes its page from the headings of the others.
        Kind::Toc => obj.is_table_of_content = true,
    }
    obj
}

/// The settings of an object that follow from its options.
fn build_options(cli: &Cli) -> wkhtmltopdf_settings::PdfObject {
    use wkhtmltopdf_settings::{LoadErrorHandling, PdfObject, PostItem};

    let mut obj = PdfObject {
        header: build_header_footer(
            cli.header_left.as_deref(),
            cli.header_center.as_deref(),
            cli.header_right.as_deref(),
            cli.header_html.as_deref(),
            cli.header_font_name.as_deref(),
            cli.header_font_size,
            cli.header_line,
            cli.no_header_line,
            cli.header_spacing,
        ),
        footer: build_header_footer(
            cli.footer_left.as_deref(),
            cli.footer_center.as_deref(),
            cli.footer_right.as_deref(),
            cli.footer_html.as_deref(),
            cli.footer_font_name.as_deref(),
            cli.footer_font_size,
            cli.footer_line,
            cli.no_footer_line,
            cli.footer_spacing,
        ),
        ..Default::default()
    };

    // Web settings
    if cli.no_background {
        obj.web.background = false;
    }
    if cli.no_images {
        obj.web.load_images = false;
    }
    if cli.disable_javascript {
        obj.web.enable_javascript = false;
    }
    if cli.disable_smart_shrinking {
        obj.web.enable_intelligent_shrinking = false;
    }
    if let Some(s) = cli.minimum_font_size {
        obj.web.minimum_font_size = Some(s);
    }
    if let Some(ref enc) = cli.encoding {
        obj.web.default_encoding = Some(enc.clone());
    }
    if let Some(ref css) = cli.user_style_sheet {
        obj.web.user_style_sheet = Some(css.clone());
    }
    if cli.enable_plugins {
        obj.web.enable_plugins = true;
    }

    // Load settings
    if let Some(ref u) = cli.username {
        obj.load.username = Some(u.clone());
    }
    if let Some(ref p) = cli.password {
        obj.load.password = Some(p.clone());
    }
    if let Some(ms) = cli.javascript_delay {
        obj.load.js_delay = ms;
    }
    if let Some(z) = cli.zoom {
        obj.load.zoom = z;
    }
    if let Some(ref ws) = cli.window_status {
        obj.load.window_status = Some(ws.clone());
    }
    if let Some(ref h) = cli.load_error_handling {
        obj.load.load_error_handling = match h.as_str() {
            "skip" => LoadErrorHandling::Skip,
            "ignore" => LoadErrorHandling::Ignore,
            _ => LoadErrorHandling::Abort,
        };
    }
    if let Some(ref h) = cli.load_media_error_handling {
        obj.load.media_load_error_handling = match h.as_str() {
            "abort" => LoadErrorHandling::Abort,
            "skip" => LoadErrorHandling::Skip,
            _ => LoadErrorHandling::Ignore,
        };
    }
    if cli.print_media_type {
        obj.load.print_media_type = true;
    }
    if cli.debug_javascript {
        obj.load.debug_javascript = true;
    }
    if cli.proxy_hostname_lookup {
        obj.load.proxy_hostname_lookup = true;
    }
    // As in the original, --allow means nothing when every file is allowed.
    if !cli.enable_local_file_access {
        obj.load.block_local_file_access = cli.disable_local_file_access || !cli.allow.is_empty();
        obj.load.allowed = cli.allow.clone();
    }
    if cli.no_stop_slow_scripts {
        obj.load.stop_slow_scripts = false;
    }
    if let Some(ref c) = cli.cache_dir {
        obj.load.cache_dir = Some(c.clone());
    }
    if let Some(ref key) = cli.ssl_key_path {
        obj.load.client_ssl_key_path = Some(key.clone());
    }
    if let Some(ref pw) = cli.ssl_key_password {
        obj.load.client_ssl_key_password = Some(pw.clone());
    }
    if let Some(ref crt) = cli.ssl_crt_path {
        obj.load.client_ssl_crt_path = Some(crt.clone());
    }
    if cli.custom_header_propagation {
        obj.load.repeat_custom_headers = true;
    }
    // Proxy
    if let Some(proxy) = &cli.proxy {
        obj.load.proxy = proxy.clone();
    }
    // SSL verification
    if cli.no_ssl_verify_peer {
        obj.load.ssl_verify_peer = false;
    }
    if cli.no_ssl_verify_host {
        obj.load.ssl_verify_host = false;
    }
    // Custom headers (pairs)
    obj.load
        .custom_headers
        .extend(collect_pairs(&cli.custom_header, "--custom-header"));
    // Cookies (pairs)
    obj.load
        .cookies
        .extend(collect_pairs(&cli.cookie, "--cookie"));
    // Form fields and files to post (pairs)
    for (items, flag, file) in [
        (&cli.post, "--post", false),
        (&cli.post_file, "--post-file", true),
    ] {
        let pairs = collect_pairs(items, flag);
        obj.load.post.extend(
            pairs
                .into_iter()
                .map(|(name, value)| PostItem { name, value, file }),
        );
    }
    // Run scripts
    obj.load.run_script.extend(cli.run_script.iter().cloned());
    // Bypass proxy hosts
    obj.load
        .bypass_proxy_for_hosts
        .extend(cli.bypass_proxy_for.iter().cloned());

    // Links
    if cli.disable_external_links {
        obj.use_external_links = false;
    }
    if cli.disable_internal_links {
        obj.use_local_links = false;
    }
    if cli.enable_forms {
        obj.produce_forms = true;
    }

    // Outline inclusion
    if cli.exclude_from_outline {
        obj.include_in_outline = false;
    }

    // Text replacements (pairs)
    obj.replacements
        .extend(collect_pairs(&cli.replace, "--replace"));

    // TOC settings
    if cli.disable_dotted_lines {
        obj.toc.use_dotted_lines = false;
    }
    if let Some(ref t) = cli.toc_header_text {
        obj.toc.caption_text = t.clone();
    }
    if cli.disable_toc_links {
        obj.toc.forward_links = false;
    }
    if cli.disable_toc_back_links {
        obj.toc.back_links = false;
    }
    if let Some(ref i) = cli.toc_level_indentation {
        obj.toc.indentation = i.clone();
    }
    if let Some(s) = cli.toc_text_size_shrink {
        obj.toc.font_scale = s;
    }
    if let Some(d) = cli.toc_depth {
        obj.toc.depth = d;
    }
    if let Some(ref x) = cli.xsl_style_sheet {
        obj.toc_xsl = Some(x.clone());
    }

    obj
}

/// Construct a [`wkhtmltopdf_settings::HeaderFooter`] value from the individual CLI header/footer
/// option values.
#[allow(clippy::too_many_arguments)]
fn build_header_footer(
    left: Option<&str>,
    center: Option<&str>,
    right: Option<&str>,
    html_url: Option<&str>,
    font_name: Option<&str>,
    font_size: Option<i32>,
    line_on: bool,
    line_off: bool,
    spacing: Option<f32>,
) -> wkhtmltopdf_settings::HeaderFooter {
    use wkhtmltopdf_settings::HeaderFooter;
    let mut hf = HeaderFooter {
        left: left.map(str::to_string),
        center: center.map(str::to_string),
        right: right.map(str::to_string),
        html_url: html_url.map(str::to_string),
        ..Default::default()
    };
    if let Some(n) = font_name {
        hf.font_name = n.to_string();
    }
    if let Some(s) = font_size {
        hf.font_size = s;
    }
    if line_on {
        hf.line = true;
    } else if line_off {
        hf.line = false;
    }
    if let Some(s) = spacing {
        hf.spacing = s;
    }
    hf
}

// ---------------------------------------------------------------------------
// Parsing helpers
// ---------------------------------------------------------------------------

/// Collect `(name, value)` string pairs from a flat list.
///
/// Clap guarantees that multi-value args with `num_args = 2` always produce
/// an even-length list; this helper handles the general case and emits a
/// warning to stderr for any trailing unpaired element.
fn collect_pairs(items: &[String], flag: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::with_capacity(items.len() / 2);
    let mut iter = items.iter();
    loop {
        match (iter.next(), iter.next()) {
            (Some(k), Some(v)) => pairs.push((k.clone(), v.clone())),
            (Some(k), None) => {
                eprintln!("warning: {flag} '{k}' has no matching value and will be ignored");
                break;
            }
            _ => break,
        }
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(args).expect("argument parsing failed")
    }

    #[test]
    fn minimal_invocation_single_input() {
        let cli = parse(&["wkhtmltopdf", "input.html", "output.pdf"]);
        assert_eq!(cli.names, vec!["input.html", "output.pdf"]);
    }

    #[test]
    fn multiple_inputs() {
        let cli = parse(&["wkhtmltopdf", "a.html", "b.html", "out.pdf"]);
        assert_eq!(cli.names.len(), 3);
        assert_eq!(cli.names.last().unwrap(), "out.pdf");
    }

    #[test]
    fn grayscale_flag() {
        let cli = parse(&["wkhtmltopdf", "--grayscale", "in.html", "out.pdf"]);
        assert!(cli.grayscale);
    }

    #[test]
    fn quiet_flag() {
        let cli = parse(&["wkhtmltopdf", "-q", "in.html", "out.pdf"]);
        assert!(cli.quiet);
    }

    #[test]
    fn orientation_landscape() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--orientation",
            "Landscape",
            "in.html",
            "out.pdf",
        ]);
        assert_eq!(cli.orientation, Some(Orientation::Landscape));
    }

    #[test]
    fn page_size_letter() {
        let cli = parse(&["wkhtmltopdf", "-s", "Letter", "in.html", "out.pdf"]);
        assert_eq!(cli.page_size, Some(PageSize::Letter));
    }

    #[test]
    fn log_level_none() {
        let cli = parse(&["wkhtmltopdf", "--log-level", "none", "in.html", "out.pdf"]);
        assert_eq!(cli.log_level, Some(LogLevel::None));
    }

    #[test]
    fn copies_option() {
        let cli = parse(&["wkhtmltopdf", "--copies", "3", "in.html", "out.pdf"]);
        assert_eq!(cli.copies, Some(3));
    }

    #[test]
    fn dpi_option() {
        let cli = parse(&["wkhtmltopdf", "--dpi", "150", "in.html", "out.pdf"]);
        assert_eq!(cli.dpi, Some(150));
    }

    #[test]
    fn margins_short_flags() {
        let cli = parse(&[
            "wkhtmltopdf",
            "-T",
            "20mm",
            "-B",
            "20mm",
            "-L",
            "15mm",
            "-R",
            "15mm",
            "in.html",
            "out.pdf",
        ]);
        assert_eq!(cli.margin_top.unwrap().to_string(), "20mm");
        assert_eq!(cli.margin_bottom.unwrap().to_string(), "20mm");
        assert_eq!(cli.margin_left.unwrap().to_string(), "15mm");
        assert_eq!(cli.margin_right.unwrap().to_string(), "15mm");
    }

    #[test]
    fn outline_flags() {
        let cli = parse(&["wkhtmltopdf", "--outline", "in.html", "out.pdf"]);
        assert!(cli.outline);

        let cli2 = parse(&["wkhtmltopdf", "--no-outline", "in.html", "out.pdf"]);
        assert!(cli2.no_outline);
    }

    #[test]
    fn outline_depth() {
        let cli = parse(&["wkhtmltopdf", "--outline-depth", "6", "in.html", "out.pdf"]);
        assert_eq!(cli.outline_depth, Some(6));
    }

    #[test]
    fn title_option() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--title",
            "My Document",
            "in.html",
            "out.pdf",
        ]);
        assert_eq!(cli.title.as_deref(), Some("My Document"));
    }

    #[test]
    fn dump_outline() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--dump-outline",
            "toc.xml",
            "in.html",
            "out.pdf",
        ]);
        assert_eq!(cli.dump_outline.as_deref(), Some("toc.xml"));
    }

    #[test]
    fn cookie_flag() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--cookie",
            "name",
            "val",
            "in.html",
            "out.pdf",
        ]);
        assert_eq!(cli.cookie, vec!["name", "val"]);
    }

    #[test]
    fn custom_header_flag() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--custom-header",
            "X-Auth",
            "token123",
            "in.html",
            "out.pdf",
        ]);
        assert_eq!(cli.custom_header, vec!["X-Auth", "token123"]);
    }

    #[test]
    fn load_error_handling() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--load-error-handling",
            "ignore",
            "in.html",
            "out.pdf",
        ]);
        assert_eq!(cli.load_error_handling.as_deref(), Some("ignore"));
    }

    #[test]
    fn zoom_option() {
        let cli = parse(&["wkhtmltopdf", "--zoom", "1.5", "in.html", "out.pdf"]);
        assert!((cli.zoom.unwrap() - 1.5).abs() < f64::EPSILON);
    }

    #[test]
    fn header_and_footer_options() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--header-left",
            "[title]",
            "--header-right",
            "[page]/[topage]",
            "--header-line",
            "--footer-center",
            "Page [page]",
            "--footer-font-size",
            "9",
            "in.html",
            "out.pdf",
        ]);
        assert_eq!(cli.header_left.as_deref(), Some("[title]"));
        assert_eq!(cli.header_right.as_deref(), Some("[page]/[topage]"));
        assert!(cli.header_line);
        assert_eq!(cli.footer_center.as_deref(), Some("Page [page]"));
        assert_eq!(cli.footer_font_size, Some(9));
    }

    #[test]
    fn replace_flag() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--replace",
            "TITLE",
            "My Title",
            "in.html",
            "out.pdf",
        ]);
        assert_eq!(cli.replace, vec!["TITLE", "My Title"]);
    }

    #[test]
    fn javascript_flags() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--disable-javascript",
            "--javascript-delay",
            "500",
            "in.html",
            "out.pdf",
        ]);
        assert!(cli.disable_javascript);
        assert_eq!(cli.javascript_delay, Some(500));
    }

    #[test]
    fn no_collate_flag() {
        let cli = parse(&["wkhtmltopdf", "--no-collate", "in.html", "out.pdf"]);
        assert!(cli.no_collate);
    }

    #[test]
    fn image_quality_and_dpi() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--image-quality",
            "80",
            "--image-dpi",
            "300",
            "in.html",
            "out.pdf",
        ]);
        assert_eq!(cli.image_quality, Some(80));
        assert_eq!(cli.image_dpi, Some(300));
    }

    #[test]
    fn invalid_orientation_fails() {
        assert!(Cli::try_parse_from([
            "wkhtmltopdf",
            "--orientation",
            "Invalid",
            "in.html",
            "out.pdf"
        ])
        .is_err());
    }

    #[test]
    fn invalid_log_level_fails() {
        assert!(Cli::try_parse_from([
            "wkhtmltopdf",
            "--log-level",
            "verbose",
            "in.html",
            "out.pdf"
        ])
        .is_err());
    }

    #[test]
    fn toc_flag() {
        let cli = parse(&["wkhtmltopdf", "--toc", "in.html", "out.pdf"]);
        assert!(cli.toc);
    }

    #[test]
    fn toc_depth_option() {
        let cli = parse(&["wkhtmltopdf", "--toc-depth", "4", "in.html", "out.pdf"]);
        assert_eq!(cli.toc_depth, Some(4));
    }

    #[test]
    fn toc_header_text_option() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--toc-header-text",
            "Contents",
            "in.html",
            "out.pdf",
        ]);
        assert_eq!(cli.toc_header_text.as_deref(), Some("Contents"));
    }

    #[test]
    fn disable_dotted_lines_flag() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--disable-dotted-lines",
            "in.html",
            "out.pdf",
        ]);
        assert!(cli.disable_dotted_lines);
    }

    #[test]
    fn xsl_style_sheet_option() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--xsl-style-sheet",
            "toc.xsl",
            "in.html",
            "out.pdf",
        ]);
        assert_eq!(cli.xsl_style_sheet.as_deref(), Some("toc.xsl"));
    }

    #[test]
    fn dump_default_toc_xsl_flag() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--dump-default-toc-xsl",
            "in.html",
            "out.pdf",
        ]);
        assert!(cli.dump_default_toc_xsl);
    }

    fn object(kind: Kind, args: &[&str]) -> wkhtmltopdf_settings::PdfObject {
        let options = parse(&[&["wkhtmltopdf"], args].concat());
        build_object(&ObjectArgs { kind, options })
    }

    #[test]
    fn a_toc_has_its_options_and_no_page() {
        let obj = object(Kind::Toc, &["--toc-depth", "5", "--header-left", "x"]);
        assert!(obj.is_table_of_content);
        assert!(obj.page.is_none());
        assert_eq!(obj.toc.depth, 5);
        assert_eq!(obj.header.left.as_deref(), Some("x"));
    }

    #[test]
    fn a_cover_has_no_header_and_footer() {
        let args = [
            "--header-left",
            "x",
            "--header-line",
            "--footer-html",
            "f.html",
            "--include-in-outline",
            "--zoom",
            "2",
        ];
        let obj = object(Kind::Cover("c.html".into()), &args);
        assert_eq!(obj.page.as_deref(), Some("c.html"));
        assert_eq!(obj.header.left, None);
        assert!(!obj.header.line);
        assert_eq!(obj.footer.html_url, None);
        assert!(!obj.include_in_outline);
        assert_eq!(obj.load.zoom, 2.0);
    }

    #[test]
    fn no_ssl_verify_peer_flag() {
        let cli = parse(&["wkhtmltopdf", "--no-ssl-verify-peer", "in.html", "out.pdf"]);
        assert!(cli.no_ssl_verify_peer);
        let obj = build_options(&cli);
        assert!(!obj.load.ssl_verify_peer);
    }

    #[test]
    fn no_ssl_verify_host_flag() {
        let cli = parse(&["wkhtmltopdf", "--no-ssl-verify-host", "in.html", "out.pdf"]);
        assert!(cli.no_ssl_verify_host);
        let obj = build_options(&cli);
        assert!(!obj.load.ssl_verify_host);
    }

    #[test]
    fn proxy_flag_parsed_into_load_settings() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--proxy",
            "http://user:pass@proxy.example.com:8080",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        use wkhtmltopdf_settings::ProxyType;
        assert!(matches!(obj.load.proxy.proxy_type, ProxyType::Http));
        assert_eq!(obj.load.proxy.host.as_deref(), Some("proxy.example.com"));
        assert_eq!(obj.load.proxy.port, Some(8080));
        assert_eq!(obj.load.proxy.username.as_deref(), Some("user"));
        assert_eq!(obj.load.proxy.password.as_deref(), Some("pass"));
    }

    // -----------------------------------------------------------------------
    // collect_pairs helper
    // -----------------------------------------------------------------------

    #[test]
    fn collect_pairs_even_list() {
        let items: Vec<String> = vec!["k1".into(), "v1".into(), "k2".into(), "v2".into()];
        let pairs = collect_pairs(&items, "--flag");
        assert_eq!(pairs.len(), 2);
        assert_eq!(pairs[0], ("k1".into(), "v1".into()));
        assert_eq!(pairs[1], ("k2".into(), "v2".into()));
    }

    #[test]
    fn collect_pairs_empty_list() {
        let items: Vec<String> = vec![];
        let pairs = collect_pairs(&items, "--flag");
        assert!(pairs.is_empty());
    }

    #[test]
    fn collect_pairs_single_pair() {
        let items: Vec<String> = vec!["name".into(), "value".into()];
        let pairs = collect_pairs(&items, "--flag");
        assert_eq!(pairs.len(), 1);
        assert_eq!(pairs[0].0, "name");
        assert_eq!(pairs[0].1, "value");
    }

    // -----------------------------------------------------------------------
    // build_global: CLI flags → PdfGlobal settings
    // -----------------------------------------------------------------------

    #[test]
    fn build_global_grayscale_sets_color_mode() {
        use wkhtmltopdf_settings::ColorMode;
        let cli = parse(&["wkhtmltopdf", "--grayscale", "in.html", "out.pdf"]);
        let g = build_global(&cli);
        assert!(matches!(g.color_mode, ColorMode::Grayscale));
    }

    #[test]
    fn build_global_quiet_sets_log_level_none() {
        let cli = parse(&["wkhtmltopdf", "-q", "in.html", "out.pdf"]);
        let g = build_global(&cli);
        assert!(matches!(g.log_level, LogLevel::None));
    }

    #[test]
    fn build_global_log_level_info() {
        let cli = parse(&["wkhtmltopdf", "--log-level", "info", "in.html", "out.pdf"]);
        let g = build_global(&cli);
        assert!(matches!(g.log_level, LogLevel::Info));
    }

    #[test]
    fn build_global_log_level_error() {
        let cli = parse(&["wkhtmltopdf", "--log-level", "error", "in.html", "out.pdf"]);
        let g = build_global(&cli);
        assert!(matches!(g.log_level, LogLevel::Error));
    }

    #[test]
    fn build_global_orientation_landscape() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--orientation",
            "Landscape",
            "in.html",
            "out.pdf",
        ]);
        let g = build_global(&cli);
        assert!(matches!(g.orientation, Orientation::Landscape));
    }

    #[test]
    fn build_global_orientation_portrait() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--orientation",
            "Portrait",
            "in.html",
            "out.pdf",
        ]);
        let g = build_global(&cli);
        assert!(matches!(g.orientation, Orientation::Portrait));
    }

    #[test]
    fn build_global_copies_and_no_collate() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--copies",
            "3",
            "--no-collate",
            "in.html",
            "out.pdf",
        ]);
        let g = build_global(&cli);
        assert_eq!(g.copies, 3);
        assert!(!g.collate);
    }

    #[test]
    fn build_global_collate_flag() {
        let cli = parse(&["wkhtmltopdf", "--collate", "in.html", "out.pdf"]);
        let g = build_global(&cli);
        assert!(g.collate);
    }

    #[test]
    fn build_global_no_pdf_compression() {
        let cli = parse(&["wkhtmltopdf", "--no-pdf-compression", "in.html", "out.pdf"]);
        let g = build_global(&cli);
        assert!(!g.use_compression);
    }

    #[test]
    fn build_global_no_outline() {
        let cli = parse(&["wkhtmltopdf", "--no-outline", "in.html", "out.pdf"]);
        let g = build_global(&cli);
        assert!(!g.outline);
    }

    #[test]
    fn build_global_outline_depth() {
        let cli = parse(&["wkhtmltopdf", "--outline-depth", "6", "in.html", "out.pdf"]);
        let g = build_global(&cli);
        assert_eq!(g.outline_depth, 6);
    }

    #[test]
    fn build_global_dump_outline() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--dump-outline",
            "toc.xml",
            "in.html",
            "out.pdf",
        ]);
        let g = build_global(&cli);
        assert_eq!(g.dump_outline.as_deref(), Some("toc.xml"));
    }

    #[test]
    fn build_global_page_offset() {
        let cli = parse(&["wkhtmltopdf", "--page-offset", "5", "in.html", "out.pdf"]);
        let g = build_global(&cli);
        assert_eq!(g.page_offset, 5);
    }

    #[test]
    fn build_global_title_sets_document_title() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--title",
            "My Document",
            "in.html",
            "out.pdf",
        ]);
        let g = build_global(&cli);
        assert_eq!(g.document_title.as_deref(), Some("My Document"));
    }

    #[test]
    fn build_global_viewport_size() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--viewport-size",
            "1280x1024",
            "in.html",
            "out.pdf",
        ]);
        let g = build_global(&cli);
        assert_eq!(g.viewport_size.as_deref(), Some("1280x1024"));
    }

    #[test]
    fn build_global_cookie_jar() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--cookie-jar",
            "/tmp/cookies.jar",
            "in.html",
            "out.pdf",
        ]);
        let g = build_global(&cli);
        assert_eq!(g.load.cookie_jar.as_deref(), Some("/tmp/cookies.jar"));
    }

    #[test]
    fn build_global_dpi() {
        let cli = parse(&["wkhtmltopdf", "--dpi", "150", "in.html", "out.pdf"]);
        let g = build_global(&cli);
        assert_eq!(g.dpi, Some(150));
    }

    #[test]
    fn build_global_image_quality_and_dpi() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--image-quality",
            "80",
            "--image-dpi",
            "300",
            "in.html",
            "out.pdf",
        ]);
        let g = build_global(&cli);
        assert_eq!(g.image_quality, 80);
        assert_eq!(g.image_dpi, 300);
    }

    #[test]
    fn build_global_margins_parsed_with_units() {
        use wkhtmltopdf_settings::Unit;
        let cli = parse(&[
            "wkhtmltopdf",
            "--margin-top",
            "20mm",
            "--margin-bottom",
            "15mm",
            "--margin-left",
            "1in",
            "--margin-right",
            "72pt",
            "in.html",
            "out.pdf",
        ]);
        let g = build_global(&cli);
        assert_eq!(g.margin.top.expect("given").to_string(), "20mm");
        assert_eq!(g.margin.bottom.expect("given").to_string(), "15mm");
        assert!((g.margin.left.value - 1.0).abs() < f64::EPSILON);
        assert!(matches!(g.margin.left.unit, Unit::Inch));
        assert!((g.margin.right.value - 72.0).abs() < f64::EPSILON);
        assert!(matches!(g.margin.right.unit, Unit::Point));
    }

    #[test]
    fn build_global_page_size_letter() {
        let cli = parse(&["wkhtmltopdf", "--page-size", "Letter", "in.html", "out.pdf"]);
        let g = build_global(&cli);
        assert!(matches!(g.size.page_size, PageSize::Letter));
    }

    // -----------------------------------------------------------------------
    // build_object: CLI flags → PdfObject settings
    // -----------------------------------------------------------------------

    #[test]
    fn build_object_page_is_set() {
        let obj = object(Kind::Page("input.html".into()), &[]);
        assert_eq!(obj.page.as_deref(), Some("input.html"));
        assert!(obj.include_in_outline);
    }

    #[test]
    fn build_object_no_background() {
        let cli = parse(&["wkhtmltopdf", "--no-background", "in.html", "out.pdf"]);
        let obj = build_options(&cli);
        assert!(!obj.web.background);
    }

    #[test]
    fn build_object_no_images() {
        let cli = parse(&["wkhtmltopdf", "--no-images", "in.html", "out.pdf"]);
        let obj = build_options(&cli);
        assert!(!obj.web.load_images);
    }

    #[test]
    fn build_object_disable_javascript() {
        let cli = parse(&["wkhtmltopdf", "--disable-javascript", "in.html", "out.pdf"]);
        let obj = build_options(&cli);
        assert!(!obj.web.enable_javascript);
    }

    #[test]
    fn build_object_disable_smart_shrinking() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--disable-smart-shrinking",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert!(!obj.web.enable_intelligent_shrinking);
    }

    #[test]
    fn build_object_minimum_font_size() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--minimum-font-size",
            "10",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert_eq!(obj.web.minimum_font_size, Some(10));
    }

    #[test]
    fn build_object_encoding() {
        let cli = parse(&["wkhtmltopdf", "--encoding", "utf-8", "in.html", "out.pdf"]);
        let obj = build_options(&cli);
        assert_eq!(obj.web.default_encoding.as_deref(), Some("utf-8"));
    }

    #[test]
    fn build_object_user_style_sheet() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--user-style-sheet",
            "style.css",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert_eq!(obj.web.user_style_sheet.as_deref(), Some("style.css"));
    }

    #[test]
    fn build_object_enable_plugins() {
        let cli = parse(&["wkhtmltopdf", "--enable-plugins", "in.html", "out.pdf"]);
        let obj = build_options(&cli);
        assert!(obj.web.enable_plugins);
    }

    #[test]
    fn build_object_load_error_handling_skip() {
        use wkhtmltopdf_settings::LoadErrorHandling;
        let cli = parse(&[
            "wkhtmltopdf",
            "--load-error-handling",
            "skip",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert!(matches!(
            obj.load.load_error_handling,
            LoadErrorHandling::Skip
        ));
    }

    #[test]
    fn build_object_load_error_handling_ignore() {
        use wkhtmltopdf_settings::LoadErrorHandling;
        let cli = parse(&[
            "wkhtmltopdf",
            "--load-error-handling",
            "ignore",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert!(matches!(
            obj.load.load_error_handling,
            LoadErrorHandling::Ignore
        ));
    }

    #[test]
    fn build_object_load_media_error_handling_abort() {
        use wkhtmltopdf_settings::LoadErrorHandling;
        let cli = parse(&[
            "wkhtmltopdf",
            "--load-media-error-handling",
            "abort",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert!(matches!(
            obj.load.media_load_error_handling,
            LoadErrorHandling::Abort
        ));
    }

    #[test]
    fn build_object_print_media_type() {
        let cli = parse(&["wkhtmltopdf", "--print-media-type", "in.html", "out.pdf"]);
        let obj = build_options(&cli);
        assert!(obj.load.print_media_type);
    }

    #[test]
    fn build_object_debug_javascript() {
        let cli = parse(&["wkhtmltopdf", "--debug-javascript", "in.html", "out.pdf"]);
        let obj = build_options(&cli);
        assert!(obj.load.debug_javascript);
    }

    #[test]
    fn build_object_proxy_hostname_lookup() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--proxy-hostname-lookup",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert!(obj.load.proxy_hostname_lookup);
    }

    #[test]
    fn build_object_disable_local_file_access() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--disable-local-file-access",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert!(obj.load.block_local_file_access);
    }

    #[test]
    fn build_object_cache_dir() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--cache-dir",
            "/tmp/cache",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert_eq!(obj.load.cache_dir.as_deref(), Some("/tmp/cache"));
    }

    #[test]
    fn build_object_ssl_cert_paths() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--ssl-key-path",
            "/path/to/key.pem",
            "--ssl-key-password",
            "keypass",
            "--ssl-crt-path",
            "/path/to/cert.pem",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert_eq!(
            obj.load.client_ssl_key_path.as_deref(),
            Some("/path/to/key.pem")
        );
        assert_eq!(obj.load.client_ssl_key_password.as_deref(), Some("keypass"));
        assert_eq!(
            obj.load.client_ssl_crt_path.as_deref(),
            Some("/path/to/cert.pem")
        );
    }

    #[test]
    fn build_object_custom_header_propagation() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--custom-header-propagation",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert!(obj.load.repeat_custom_headers);
    }

    #[test]
    fn build_object_username_and_password() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--username",
            "admin",
            "--password",
            "secret",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert_eq!(obj.load.username.as_deref(), Some("admin"));
        assert_eq!(obj.load.password.as_deref(), Some("secret"));
    }

    #[test]
    fn build_object_javascript_delay() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--javascript-delay",
            "500",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert_eq!(obj.load.js_delay, 500);
    }

    #[test]
    fn build_object_zoom() {
        let cli = parse(&["wkhtmltopdf", "--zoom", "1.5", "in.html", "out.pdf"]);
        let obj = build_options(&cli);
        assert!((obj.load.zoom - 1.5).abs() < f64::EPSILON);
    }

    #[test]
    fn build_object_window_status() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--window-status",
            "ready",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert_eq!(obj.load.window_status.as_deref(), Some("ready"));
    }

    #[test]
    fn build_object_custom_headers_as_pairs() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--custom-header",
            "X-Foo",
            "bar",
            "--custom-header",
            "X-Baz",
            "qux",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert_eq!(obj.load.custom_headers.len(), 2);
        assert_eq!(obj.load.custom_headers[0], ("X-Foo".into(), "bar".into()));
        assert_eq!(obj.load.custom_headers[1], ("X-Baz".into(), "qux".into()));
    }

    #[test]
    fn build_object_cookies_as_pairs() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--cookie",
            "session",
            "abc123",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert_eq!(obj.load.cookies.len(), 1);
        assert_eq!(obj.load.cookies[0], ("session".into(), "abc123".into()));
    }

    #[test]
    fn build_object_run_script() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--run-script",
            "console.log('ok');",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert_eq!(obj.load.run_script.len(), 1);
        assert_eq!(obj.load.run_script[0], "console.log('ok');");
    }

    #[test]
    fn build_object_allow_paths() {
        let cli = parse(&["wkhtmltopdf", "--allow", "/tmp/data", "in.html", "out.pdf"]);
        let obj = build_options(&cli);
        assert!(obj.load.allowed.contains(&"/tmp/data".to_string()));
        assert!(obj.load.block_local_file_access);
    }

    #[test]
    fn build_object_bypass_proxy_for() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--bypass-proxy-for",
            "internal.host",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert!(obj
            .load
            .bypass_proxy_for_hosts
            .contains(&"internal.host".to_string()));
    }

    #[test]
    fn build_object_disable_external_links() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--disable-external-links",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert!(!obj.use_external_links);
    }

    #[test]
    fn build_object_disable_internal_links() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--disable-internal-links",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert!(!obj.use_local_links);
    }

    #[test]
    fn build_object_enable_forms() {
        let cli = parse(&["wkhtmltopdf", "--enable-forms", "in.html", "out.pdf"]);
        let obj = build_options(&cli);
        assert!(obj.produce_forms);
    }

    #[test]
    fn build_object_exclude_from_outline() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--exclude-from-outline",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert!(!obj.include_in_outline);
    }

    #[test]
    fn build_object_replace_pairs() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--replace",
            "FOO",
            "bar",
            "--replace",
            "BAZ",
            "qux",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert_eq!(obj.replacements.len(), 2);
        assert_eq!(obj.replacements[0], ("FOO".into(), "bar".into()));
        assert_eq!(obj.replacements[1], ("BAZ".into(), "qux".into()));
    }

    #[test]
    fn build_object_toc_settings() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--disable-dotted-lines",
            "--toc-header-text",
            "Index",
            "--toc-depth",
            "2",
            "--toc-level-indentation",
            "2em",
            "--toc-text-size-shrink",
            "0.9",
            "--xsl-style-sheet",
            "custom.xsl",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert!(!obj.toc.use_dotted_lines);
        assert_eq!(obj.toc.caption_text, "Index");
        assert_eq!(obj.toc.depth, 2);
        assert_eq!(obj.toc.indentation, "2em");
        assert!((obj.toc.font_scale - 0.9).abs() < 1e-6);
        assert_eq!(obj.toc_xsl.as_deref(), Some("custom.xsl"));
    }

    #[test]
    fn build_object_disable_toc_links() {
        let cli = parse(&["wkhtmltopdf", "--disable-toc-links", "in.html", "out.pdf"]);
        let obj = build_options(&cli);
        assert!(!obj.toc.forward_links);
    }

    #[test]
    fn build_object_disable_toc_back_links() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--disable-toc-back-links",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert!(!obj.toc.back_links);
    }

    #[test]
    fn build_object_header_settings() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--header-left",
            "Left",
            "--header-center",
            "Center",
            "--header-right",
            "Right",
            "--header-font-name",
            "Times New Roman",
            "--header-font-size",
            "14",
            "--header-line",
            "--header-spacing",
            "5",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert_eq!(obj.header.left.as_deref(), Some("Left"));
        assert_eq!(obj.header.center.as_deref(), Some("Center"));
        assert_eq!(obj.header.right.as_deref(), Some("Right"));
        assert_eq!(obj.header.font_name, "Times New Roman");
        assert_eq!(obj.header.font_size, 14);
        assert!(obj.header.line);
        assert!((obj.header.spacing - 5.0).abs() < 1e-6);
    }

    #[test]
    fn build_object_footer_settings() {
        let cli = parse(&[
            "wkhtmltopdf",
            "--footer-html",
            "footer.html",
            "--footer-spacing",
            "3",
            "--footer-center",
            "Page [page]",
            "in.html",
            "out.pdf",
        ]);
        let obj = build_options(&cli);
        assert_eq!(obj.footer.html_url.as_deref(), Some("footer.html"));
        assert!((obj.footer.spacing - 3.0).abs() < 1e-6);
        assert_eq!(obj.footer.center.as_deref(), Some("Page [page]"));
    }
}
