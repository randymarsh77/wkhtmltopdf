//! Builds a C program against the original headers in `src/lib`, links it to
//! the shared library, and looks at the documents it gets.
//!
//! As in `crates/cli/tests/convert.rs`, `WKHTMLTOPDF_TEST_BACKENDS` names the
//! engines to test.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

use lopdf::Document;
use tempfile::TempDir;

/// Every build has printpdf.  It takes no pictures.
const PRINTPDF: &str = "printpdf";

fn browsers() -> Vec<String> {
    if let Ok(list) = std::env::var("WKHTMLTOPDF_TEST_BACKENDS") {
        return list.split(',').map(|name| name.trim().into()).collect();
    }
    if cfg!(feature = "qt-webkit") {
        vec!["qt".into()]
    } else {
        Vec::new()
    }
}

fn backends() -> Vec<String> {
    let mut backends = browsers();
    backends.push(PRINTPDF.into());
    backends
}

// ---------------------------------------------------------------------------
// The program
// ---------------------------------------------------------------------------

struct Program {
    path: PathBuf,
    /// Where Windows has to look for the library.
    library_dir: PathBuf,
    _dir: TempDir,
}

/// The files of the shared library.  `cargo test` does not say where it has
/// them, so this asks for a build, which has nothing left to do as a rule.
fn library_files() -> Vec<PathBuf> {
    let mut cargo = Command::new(env!("CARGO"));
    cargo.args(["build", "--workspace", "--message-format=json"]);
    if cfg!(feature = "qt-webkit") {
        cargo.args(["--features", "qt-webkit"]);
    }
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let output = cargo.current_dir(workspace).output().expect("run cargo");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let messages = String::from_utf8(output.stdout).expect("UTF-8");
    let library = messages
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|message| {
            message["reason"] == "compiler-artifact" && message["target"]["name"] == "wkhtmltox"
        })
        .expect("a message about the library");
    let files = library["filenames"].as_array().expect("its files");
    files
        .iter()
        .map(|file| file.as_str().expect("a path").into())
        .collect()
}

fn host() -> String {
    let output = Command::new(env!("CARGO")).arg("-vV").output();
    let version = String::from_utf8(output.expect("run cargo").stdout).expect("UTF-8");
    let host = version.lines().find_map(|line| line.strip_prefix("host: "));
    host.expect("the host").into()
}

fn build_program() -> Program {
    let dir = tempfile::tempdir().expect("temp dir");
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));

    // The headers include each other as installed ones: <wkhtmltox/...>.
    let headers = dir.path().join("wkhtmltox");
    std::fs::create_dir(&headers).expect("a directory for the headers");
    for name in ["pdf.h", "image.h", "dllbegin.inc", "dllend.inc"] {
        let original = here.join("../../src/lib").join(name);
        std::fs::copy(original, headers.join(name)).expect("copy a header");
    }

    // What the linker takes: the library itself, or on Windows its .lib.
    let files = library_files();
    let find = |endings: &[&str]| {
        let is_it = |file: &&PathBuf| {
            let name = file.to_string_lossy();
            endings.iter().any(|ending| name.ends_with(ending))
        };
        files.iter().find(is_it).expect("the shared library")
    };
    let library = if cfg!(target_env = "msvc") {
        find(&[".dll.lib"])
    } else {
        find(&[".so", ".dylib", ".dll"])
    };

    let host = host();
    let compiler = cc::Build::new()
        .cargo_metadata(false)
        .host(&host)
        .target(&host)
        .opt_level(0)
        .include(dir.path())
        .get_compiler();
    let path = dir
        .path()
        .join(format!("convert{}", std::env::consts::EXE_SUFFIX));
    let mut command = compiler.to_command();
    command.arg(here.join("tests/convert.c")).arg(library);
    if compiler.is_like_msvc() {
        command.arg(format!("/Fe{}", path.display()));
    } else {
        command.arg("-o").arg(&path);
    }
    let output = command.current_dir(dir.path()).output().expect("run cc");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Program {
        path,
        library_dir: library.parent().expect("a directory").into(),
        _dir: dir,
    }
}

/// Run the program: see `convert.c` for its arguments.
fn run(kind: &str, html: &Path, output: &Path, settings: &[(&str, &str)]) -> Output {
    static PROGRAM: OnceLock<Program> = OnceLock::new();
    let program = PROGRAM.get_or_init(build_program);
    let mut command = Command::new(&program.path);
    command.arg(kind).arg(html).arg(output);
    for (name, value) in settings {
        command.arg(format!("{name}={value}"));
    }
    if cfg!(windows) {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let dirs = std::env::split_paths(&path);
        let dirs = std::iter::once(program.library_dir.clone()).chain(dirs);
        command.env("PATH", std::env::join_paths(dirs).expect("a PATH"));
    }
    command.output().expect("run the program")
}

fn assert_converted(output: &Output, what: &str) {
    assert_eq!(
        output.status.code(),
        Some(0),
        "{what}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

// ---------------------------------------------------------------------------
// Pages and documents
// ---------------------------------------------------------------------------

const PAGE: &str = "<html><head><meta charset=\"utf-8\"/></head><body style=\"margin:0\">\
                    <div style=\"height:200px;background:#f00\">Hello</div></body></html>";

struct Files(TempDir);

impl Files {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("page.html"), PAGE).expect("write page");
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn name(&self, name: &str) -> String {
        self.path(name).to_str().expect("UTF-8").into()
    }

    fn read(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.path(name)).expect("read a file")
    }
}

fn assert_is_the_page_as_pdf(document: &[u8], what: &str) {
    let document = Document::load_mem(document).expect("a PDF");
    let text = document.extract_text(&[1]).expect("page text");
    let text: String = text.split_whitespace().collect();
    assert_eq!(text, "Hello", "{what}");
}

fn assert_is_the_page_as_picture(picture: &[u8], what: &str) {
    let picture = image::load_from_memory(picture).expect("a picture");
    let colour = *picture.to_rgb8().get_pixel(100, 150);
    let is_red = colour.0[0] > 195 && colour.0[1] < 60 && colour.0[2] < 60;
    assert!(is_red, "{what}: {colour:?}");
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[test]
fn html_given_as_data_is_converted() {
    for backend in backends() {
        let files = Files::new();
        let (page, output) = (files.path("page.html"), files.path("output"));
        // As in the original, the data wins over the page.
        let settings = [
            ("backend", backend.as_str()),
            ("object.page", "missing.html"),
        ];
        assert_converted(&run("pdf", &page, &output, &settings), &backend);
        assert_is_the_page_as_pdf(&files.read("output"), &backend);
    }
    for backend in browsers() {
        let files = Files::new();
        let (page, output) = (files.path("page.html"), files.path("output"));
        let settings = [("backend", backend.as_str()), ("in", "missing.html")];
        assert_converted(&run("image", &page, &output, &settings), &backend);
        assert_is_the_page_as_picture(&files.read("output"), &backend);
    }
}

#[test]
fn the_document_is_written_to_out() {
    let none = Path::new("");
    for backend in backends() {
        let files = Files::new();
        let (page, out) = (files.name("page.html"), files.name("out.pdf"));
        let settings = [
            ("backend", &*backend),
            ("object.page", &*page),
            ("out", &*out),
        ];
        let output = run("pdf", none, &files.path("output"), &settings);
        assert_converted(&output, &backend);
        assert_is_the_page_as_pdf(&files.read("out.pdf"), &backend);
        assert!(files.read("output").is_empty(), "{backend}");
    }
    for backend in browsers() {
        let files = Files::new();
        let (page, out) = (files.name("page.html"), files.name("out.png"));
        let settings = [("backend", &*backend), ("in", &*page), ("out", &*out)];
        let output = run("image", none, &files.path("output"), &settings);
        assert_converted(&output, &backend);
        assert_is_the_page_as_picture(&files.read("out.png"), &backend);
        assert!(files.read("output").is_empty(), "{backend}");
    }
}

#[test]
fn out_names_the_format_of_a_picture() {
    use image::ImageFormat::{Bmp, Jpeg};
    for backend in browsers() {
        let files = Files::new();
        let page = files.path("page.html");
        let convert = |out: &str, settings: &[(&str, &str)]| {
            let settings = [&[("backend", backend.as_str()), ("out", out)], settings].concat();
            run("image", &page, &files.path("output"), &settings)
        };
        for (name, settings, format) in [
            ("out.jpg", &[][..], Jpeg),
            ("out.bmp", &[("fmt", "")], Bmp),
            ("out.png", &[("fmt", "jpg")], Jpeg),
        ] {
            let what = format!("{backend} {name}");
            assert_converted(&convert(&files.name(name), settings), &what);
            let picture = files.read(name);
            assert_eq!(image::guess_format(&picture).ok(), Some(format), "{what}");
            assert_is_the_page_as_picture(&picture, &what);
        }

        let output = convert("-", &[]);
        assert_converted(&output, &backend);
        let format = image::guess_format(&output.stdout).ok();
        assert_eq!(format, Some(Jpeg), "{backend}");

        for (name, settings) in [("out.gif", &[][..]), ("gif.png", &[("fmt", "gif")])] {
            let output = convert(&files.name(name), settings);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(1), "{backend}: {stderr}");
            assert!(stderr.contains("image format"), "{backend}: {stderr}");
            assert!(!files.path(name).exists(), "{backend}");
        }
    }
}

#[test]
fn a_dash_as_out_is_stdout() {
    for backend in backends() {
        let files = Files::new();
        let settings = [("backend", backend.as_str()), ("out", "-")];
        let page = files.path("page.html");
        let output = run("pdf", &page, &files.path("output"), &settings);
        assert_converted(&output, &backend);
        assert!(output.stdout.starts_with(b"%PDF-"), "{backend}");
        assert_is_the_page_as_pdf(&output.stdout, &backend);
        assert!(files.read("output").is_empty(), "{backend}");
    }
}

#[test]
fn a_file_that_cannot_be_written_is_an_error() {
    let mut runs: Vec<(&str, String)> = Vec::new();
    runs.extend(backends().into_iter().map(|backend| ("pdf", backend)));
    runs.extend(browsers().into_iter().map(|backend| ("image", backend)));
    for (kind, backend) in runs {
        let files = Files::new();
        let out = files.name("missing-directory/out.png");
        let settings = [("backend", backend.as_str()), ("out", out.as_str())];
        let page = files.path("page.html");
        let output = run(kind, &page, &files.path("output"), &settings);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{backend}: {stderr}");
        assert!(stderr.contains("Error: "), "{backend}: {stderr}");
        assert!(stderr.contains(&out), "{backend}: {stderr}");
        assert!(files.read("output").is_empty(), "{backend}");
    }
}

/// A page of `body` as the program converts it.
fn pdf_of(backend: &str, body: &str, settings: &[(&str, &str)]) -> Document {
    let files = Files::new();
    let page = files.path("body.html");
    let html = format!("<html><head></head><body style=\"margin:0\">{body}</body></html>");
    std::fs::write(&page, html).expect("write page");
    let settings = [&[("backend", backend)], settings].concat();
    let output = run("pdf", &page, &files.path("output"), &settings);
    assert_converted(&output, backend);
    Document::load_mem(&files.read("output")).expect("a PDF")
}

fn title(document: &Document) -> String {
    let info = document.trailer.get(b"Info").expect("Info");
    let info = document.dereference(info).expect("Info").1;
    let title = info.as_dict().and_then(|info| info.get(b"Title"));
    title.and_then(lopdf::decode_text_string).expect("Title")
}

#[test]
fn names_of_the_original_are_followed() {
    for backend in backends() {
        let settings = [
            // Windows does not give a C program its arguments in UTF-8.
            ("documentTitle", "The title"),
            ("orientation", "landscape"),
            ("resolution", "high"),
        ];
        let document = pdf_of(&backend, "<p>Hello</p>", &settings);
        assert_eq!(title(&document), "The title", "{backend}");
    }
    for backend in browsers() {
        let body = "<style>@media print { #s { display: none } }\
                    @media screen { #p { display: none } }</style>\
                    <p id=\"s\">Screen</p><p id=\"p\">Print</p>";
        for (settings, expected) in [
            (&[][..], "Screen"),
            (&[("object.web.printMediaType", "true")], "Print"),
        ] {
            let document = pdf_of(&backend, body, settings);
            let text = document.extract_text(&[1]).expect("page text");
            assert_eq!(text.trim(), expected, "{backend}");
        }
    }
}

#[test]
fn margins_are_those_of_the_original_by_default() {
    // The page has room for 472 pixels without margins, and for 378 between
    // those of 10 mm.
    let body = "<div style=\"height:380px\">Hello</div><div style=\"height:40px\">End</div>";
    let paper = [("size.width", "100mm"), ("size.height", "10cm")];
    for backend in browsers() {
        let pages = |settings: &[_]| {
            let settings = [&paper, settings].concat();
            pdf_of(&backend, body, &settings).get_pages().len()
        };
        assert_eq!(pages(&[]), 2, "{backend}");
        let none = [("margin.top", "0"), ("margin.bottom", "0mm")];
        assert_eq!(pages(&none), 1, "{backend}");

        // Both change how large a pixel is.
        let constant = ("object.web.enableIntelligentShrinking", "false");
        assert_eq!(pages(&[none[0], none[1], constant]), 2, "{backend}");
        let small = ("object.load.zoomFactor", "0.8");
        assert_eq!(pages(&[small]), 1, "{backend}");
    }
}

#[test]
fn headers_and_footers_are_on_every_page() {
    let body = "<p>One</p><p style=\"break-before:page\">Two</p>";
    for backend in browsers() {
        let settings = [
            ("pageOffset", "5"),
            ("object.header.left", "[page]/[topage]"),
        ];
        let document = pdf_of(&backend, body, &settings);
        let pages = document.get_pages();
        assert_eq!(pages.len(), 2, "{backend}");
        for page in pages.values() {
            let content = document.get_page_content(*page);
            let content = String::from_utf8_lossy(&content);
            assert!(content.contains("/WkStamp0 Do"), "{backend}: {content}");
        }
    }
}

#[test]
fn settings_without_effect_are_warnings() {
    let mut runs = Vec::new();
    for backend in backends() {
        runs.push(("pdf", "load.cookieJar", "object.load.cacheDir", backend));
    }
    for backend in browsers() {
        runs.push((
            "image",
            "loadGlobal.cookieJar",
            "loadPage.cacheDir",
            backend,
        ));
    }
    for (kind, cookie_jar, cache_dir, backend) in runs {
        let files = Files::new();
        let warnings = |settings: &[(&str, &str)]| {
            let common = [
                ("backend", &*backend),
                (cookie_jar, "jar"),
                (cache_dir, "dir"),
            ];
            let settings = [&common, settings].concat();
            let page = files.path("page.html");
            let output = run(kind, &page, &files.path("output"), &settings);
            assert_converted(&output, &backend);
            let stderr = String::from_utf8(output.stderr).expect("UTF-8");
            let warnings = stderr.lines().filter(|line| line.starts_with("Warning: "));
            warnings.map(str::to_owned).collect::<Vec<_>>()
        };
        let expected = ["--cache-dir", "--cookie-jar"]
            .map(|option| format!("Warning: {option} has no effect with this backend"));
        assert_eq!(warnings(&[]), expected, "{kind} {backend}");
        assert_eq!(
            warnings(&[("logLevel", "warn")]),
            expected,
            "{kind} {backend}"
        );
        for silent in [("quiet", "true"), ("logLevel", "error")] {
            assert!(
                warnings(&[silent]).is_empty(),
                "{kind} {backend} {silent:?}"
            );
        }
    }
}

#[test]
fn local_files_can_be_blocked() {
    let files = Files::new();
    let picture = "<svg xmlns='http://www.w3.org/2000/svg' width='300' height='300'>\
                   <rect width='300' height='300' fill='#f00'/></svg>";
    std::fs::write(files.path("picture.svg"), picture).expect("write a picture");
    let page = files.path("local.html");
    // The program gives the page to the library as text, which has no folder.
    let path = files.name("picture.svg").replace('\\', "/");
    let html = format!(
        "<!DOCTYPE html><body style='margin:0'>\
         <img width=300 height=300 src='file:///{}'>",
        path.trim_start_matches('/')
    );
    std::fs::write(&page, html).expect("write page");
    for backend in browsers() {
        for (blocks, colour) in [("false", [255, 0, 0]), ("true", [255; 3])] {
            let out = files.path("out.png");
            let settings = [
                ("backend", &*backend),
                ("fmt", "png"),
                ("loadPage.blockLocalFileAccess", blocks),
            ];
            let output = run("image", &page, &out, &settings);
            assert_converted(&output, &backend);
            let picture = image::load_from_memory(&files.read("out.png")).expect("a picture");
            let pixel = picture.to_rgb8().get_pixel(100, 100).0;
            let is_near = pixel.iter().zip(colour).all(|(a, b)| a.abs_diff(b) < 60);
            assert!(is_near, "{backend}, {blocks}: {pixel:?}");

            // WebKitGTK does not say what it blocks.
            let is_silent = backend == "webkit" && cfg!(target_os = "linux");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(
                stderr.contains("Blocked access to file"),
                blocks == "true" && !is_silent,
                "{backend}: {stderr}"
            );
        }
    }
}

#[test]
fn a_table_of_contents_is_an_object_without_a_page() {
    for backend in browsers() {
        let files = Files::new();
        let settings = [
            ("backend", backend.as_str()),
            ("object.isTableOfContent", "true"),
            ("object.toc.captionText", "Index"),
        ];
        let output = run("pdf", Path::new(""), &files.path("output"), &settings);
        assert!(output.status.success(), "{backend}: {output:?}");
        let document = Document::load_mem(&files.read("output")).expect("a PDF");
        let text = document.extract_text(&[1]).expect("page text");
        // As in the original, it lists itself.
        let mut characters: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
        characters.sort_unstable();
        assert_eq!(String::from_iter(characters), "1IIddeennxx", "{backend}");
    }
}

/// Answer every request with this, as long as the test runs, and give the address.
fn serve(response: &'static str) -> String {
    use std::io::{BufRead, BufReader, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let address = listener.local_addr().expect("its address");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            // Browsers open connections that they do not use.
            std::thread::spawn(move || {
                let lines = BufReader::new(&stream).lines();
                // Closing with a part of it unread would lose the response.
                let ends = lines.map_while(Result::ok).any(|line| line.is_empty());
                if ends {
                    let _ = stream.write_all(response.as_bytes());
                }
            });
        }
    });
    format!("http://{address}/")
}

#[test]
fn errors_of_servers_have_the_numbers_of_the_original() {
    let missing = serve(
        "HTTP/1.1 404 Not Found\r\nContent-Type: text/html\r\nContent-Length: 10\r\n\
         Connection: close\r\n\r\n<p>Missing",
    );
    let empty = serve(
        "HTTP/1.1 503 Service Unavailable\r\nContent-Type: text/html\r\n\
         Content-Length: 0\r\nConnection: close\r\n\r\n",
    );
    for backend in browsers() {
        for (kind, page, handling) in [
            ("pdf", "object.page", "object.load.loadErrorHandling"),
            ("image", "in", "loadPage.loadErrorHandling"),
        ] {
            let files = Files::new();
            let convert = |url: &str, how: &str| {
                let settings = [
                    ("backend", &*backend),
                    (page, url),
                    (handling, how),
                    ("fmt", "png"),
                ];
                // The setting for the format is one of pictures.
                let settings = &settings[..if kind == "pdf" { 3 } else { 4 }];
                let output = run(kind, Path::new(""), &files.path("output"), settings);
                let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
                let is_empty = files.read("output").is_empty();
                (output.status.code(), is_empty, stderr)
            };

            // There is a document, so this is not a failure.
            let (code, is_empty, stderr) = convert(&missing, "abort");
            assert_eq!((code, is_empty), (Some(0), false), "{backend}: {stderr}");
            assert!(stderr.contains("HTTP error code: 1203"), "{stderr}");
            let error = format!("Error: Failed to load {missing}, with network status code 203");
            assert!(stderr.contains(&error), "{backend}: {stderr}");

            let (code, is_empty, stderr) = convert(&empty, "abort");
            assert_eq!((code, is_empty), (Some(1), true), "{backend}: {stderr}");
            assert!(stderr.contains("HTTP error code: 1301"), "{stderr}");
            let error = format!("Error: Failed loading page {empty} (sometimes");
            assert!(stderr.contains(&error), "{backend}: {stderr}");

            let (code, is_empty, stderr) = convert(&empty, "ignore");
            assert_eq!((code, is_empty), (Some(0), false), "{backend}: {stderr}");
            assert!(stderr.contains("HTTP error code: 1301"), "{stderr}");
            let warning = format!("Warning: Failed loading page {empty} (ignored)");
            assert!(stderr.contains(&warning), "{backend}: {stderr}");
        }
    }
}
