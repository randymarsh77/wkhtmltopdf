//! Runs the two binaries and looks at the documents they write.
//!
//! The engines to test are named by `WKHTMLTOPDF_TEST_BACKENDS`, separated by
//! commas.  An engine on that list has to work: a test never skips one because
//! it is missing.  Without the variable only Qt WebEngine is tested, in builds
//! that have it: the others need a display or a browser on the machine.

use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use lopdf::{Document, Object};
use tempfile::TempDir;

fn backends() -> Vec<String> {
    if let Ok(list) = std::env::var("WKHTMLTOPDF_TEST_BACKENDS") {
        return list.split(',').map(|name| name.trim().into()).collect();
    }
    if cfg!(feature = "qt-webkit") {
        vec!["qt".into()]
    } else {
        Vec::new()
    }
}

/// A directory with pages to convert.
struct Pages(TempDir);

impl Pages {
    fn new() -> Self {
        Self(tempfile::tempdir().expect("temp dir"))
    }

    fn add(&self, name: &str, body: &str) -> PathBuf {
        let path = self.0.path().join(name);
        let html = format!("<!DOCTYPE html><meta charset=utf-8><body style='margin:0'>{body}");
        std::fs::write(&path, html).expect("write page");
        path
    }

    fn output(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
}

/// Run a binary, and fail when it does not end.
fn run(binary: &str, args: &[&str], files: &[&Path]) -> Output {
    let child = Command::new(binary)
        .args(args)
        .args(files)
        .stderr(Stdio::piped())
        .spawn()
        .expect("run the binary");
    wait(child, args)
}

/// Run a binary with `page` on stdin, and give what it wrote to stdout.
fn pipe(binary: &str, args: &[&str], page: &str) -> (Output, Vec<u8>) {
    // A file has room for all of it, and a pipe nobody reads does not.
    let mut stdout = tempfile::tempfile().expect("temp file");
    let mut child = Command::new(binary)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(stdout.try_clone().expect("the same file"))
        .stderr(Stdio::piped())
        .spawn()
        .expect("run the binary");
    let mut stdin = child.stdin.take().expect("stdin");
    // A binary that does not read stdin fails the test later, with a message.
    let _ = stdin.write_all(page.as_bytes());
    drop(stdin);
    let output = wait(child, args);
    let mut document = Vec::new();
    stdout.rewind().expect("go to its start");
    stdout.read_to_end(&mut document).expect("read it");
    (output, document)
}

fn wait(mut child: Child, args: &[&str]) -> Output {
    let deadline = Instant::now() + Duration::from_secs(180);
    while child.try_wait().expect("wait for the binary").is_none() {
        if Instant::now() > deadline {
            child.kill().expect("stop the binary");
            panic!("{args:?} did not end in three minutes");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    child.wait_with_output().expect("read its messages")
}

fn succeed(binary: &str, args: &[&str], files: &[&Path]) -> Output {
    let output = run(binary, args, files);
    assert!(
        output.status.success(),
        "{args:?} ended with {}: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

/// Convert to PDF, and open the result.
fn pdf(args: &[&str], files: &[&Path]) -> Document {
    succeed(env!("CARGO_BIN_EXE_wkhtmltopdf"), args, files);
    Document::load(files.last().expect("an output file")).expect("a PDF")
}

/// Convert to PNG, and open the result.
fn png(args: &[&str], files: &[&Path]) -> image::RgbImage {
    succeed(env!("CARGO_BIN_EXE_wkhtmltoimage"), args, files);
    image::open(files.last().expect("an output file"))
        .expect("an image")
        .to_rgb8()
}

/// The words on a page, without the spaces: engines place them differently.
fn text(doc: &Document, page: u32) -> String {
    doc.extract_text(&[page])
        .expect("page text")
        .split_whitespace()
        .collect()
}

const A4: (f32, f32) = (595.0, 842.0);

/// Width and height of a page in points.
fn page_size(doc: &Document, page: u32) -> (f32, f32) {
    let mut node = doc.get_dictionary(doc.get_pages()[&page]).expect("page");
    let media_box = loop {
        if let Ok(value) = node.get(b"MediaBox") {
            break doc.dereference(value).expect("MediaBox").1;
        }
        let parent = node.get(b"Parent").and_then(Object::as_reference);
        node = doc.get_dictionary(parent.expect("Parent")).expect("Pages");
    };
    let sides: Vec<f32> = media_box
        .as_array()
        .expect("four numbers")
        .iter()
        .map(|side| side.as_float().expect("a number"))
        .collect();
    (sides[2] - sides[0], sides[3] - sides[1])
}

/// All pages have this size, to a point.
fn assert_page_size(doc: &Document, expected: (f32, f32)) {
    for page in doc.get_pages().keys() {
        let size = page_size(doc, *page);
        assert!(
            (size.0 - expected.0).abs() <= 1.0 && (size.1 - expected.1).abs() <= 1.0,
            "page {page} is {size:?} points, expected {expected:?}"
        );
    }
}

/// Convert one page with one backend.
fn page_pdf(backend: &str, args: &[&str], body: &str) -> Document {
    println!("{backend} {args:?}");
    let pages = Pages::new();
    let page = pages.add("page.html", body);
    let args = [&["--backend", backend], args].concat();
    pdf(&args, &[&page, &pages.output("out.pdf")])
}

/// Take a picture of one page with one backend.
fn page_png(backend: &str, args: &[&str], body: &str) -> image::RgbImage {
    println!("{backend} {args:?}");
    let pages = Pages::new();
    let page = pages.add("page.html", body);
    let args = [&["--backend", backend], args].concat();
    png(&args, &[&page, &pages.output("out.png")])
}

/// Whether two colours look the same, whatever the colour profile did to them.
fn is_near(pixel: &image::Rgb<u8>, expected: [u8; 3]) -> bool {
    pixel
        .0
        .iter()
        .zip(expected)
        .all(|(a, b)| a.abs_diff(b) < 60)
}

// ---------------------------------------------------------------------------
// Every engine
// ---------------------------------------------------------------------------

#[test]
fn every_input_is_in_the_pdf_in_order() {
    for backend in backends() {
        let pages = Pages::new();
        let first = pages.add("1.html", "<p>First</p>");
        let second = pages.add("2.html", "<p>Second</p>");
        let doc = pdf(
            &["--backend", &backend],
            &[&first, &second, &pages.output("out.pdf")],
        );
        assert_eq!(doc.get_pages().len(), 2, "{backend}");
        assert_eq!(text(&doc, 1), "First", "{backend}");
        assert_eq!(text(&doc, 2), "Second", "{backend}");
    }
}

#[test]
fn scripts_of_the_page_run() {
    for backend in backends() {
        let pages = Pages::new();
        let page = pages.add(
            "page.html",
            "<p id=p>Before</p><script>p.textContent = 'After'</script>",
        );
        let doc = pdf(&["--backend", &backend], &[&page, &pages.output("out.pdf")]);
        assert_eq!(text(&doc, 1), "After", "{backend}");
    }
}

#[test]
fn a_picture_shows_the_page() {
    for backend in backends() {
        let pages = Pages::new();
        let page = pages.add(
            "page.html",
            "<div style='display:flex;height:200px'>\
             <div style='flex:1;background:#f00'></div>\
             <div style='flex:1;background:#00f'></div></div>",
        );
        let picture = png(&["--backend", &backend], &[&page, &pages.output("out.png")]);
        let (left, right) = (picture.width() / 4, picture.width() * 3 / 4);
        let colours = [picture.get_pixel(left, 100), picture.get_pixel(right, 100)];
        assert!(is_near(colours[0], [255, 0, 0]), "{backend}: {colours:?}");
        assert!(is_near(colours[1], [0, 0, 255]), "{backend}: {colours:?}");
    }
}

#[test]
fn a_picture_is_as_large_as_the_page() {
    for backend in backends() {
        let picture = page_png(&backend, &[], "<div style='height:300px'></div>");
        assert_eq!(picture.dimensions(), (1024, 300));

        // Taller than anything a screen or a graphics card has room for.
        let tall = "<div style='height:19990px'></div>\
                    <div style='height:10px;background:#f00'></div>";
        let picture = page_png(&backend, &["--width", "200"], tall);
        assert_eq!(picture.dimensions(), (200, 20000));
        assert!(is_near(picture.get_pixel(100, 19995), [255, 0, 0]));
        assert!(is_near(picture.get_pixel(100, 19980), [255, 255, 255]));
    }
}

#[test]
fn picture_size_options_are_followed() {
    let wide = "<div style='height:100px;width:600px'></div>";
    let sizes: &[(&[&str], &str, (u32, u32))] = &[
        (&["--width", "400"], wide, (600, 100)),
        (
            &["--width", "400", "--disable-smart-width"],
            wide,
            (400, 100),
        ),
        (
            &["--width", "400", "--height", "250"],
            "<p>Hello</p>",
            (400, 250),
        ),
        // A crop is a part of the picture, not scaled to the width.
        (&["--width", "400", "--crop-w", "50"], wide, (50, 100)),
    ];
    for backend in backends() {
        for (args, body, size) in sizes {
            assert_eq!(page_png(&backend, args, body).dimensions(), *size);
        }
    }
}

#[test]
fn a_picture_without_scripts_is_as_large_as_the_page() {
    // Chrome refuses: see protection_a_backend_cannot_give_is_refused.
    for backend in backends().iter().filter(|name| *name != "chrome") {
        let body = "<div style='height:1500px;width:600px'></div>";
        let args = ["--width", "400", "--disable-javascript"];
        assert_eq!(page_png(backend, &args, body).dimensions(), (600, 1500));
    }
}

#[test]
fn what_cannot_be_scrolled_to_does_not_widen_a_picture() {
    let body = "<style>body { overflow-x: hidden }</style>\
                <div style='height:100px;width:2000px'></div>";
    for backend in backends() {
        assert_eq!(page_png(&backend, &[], body).dimensions(), (1024, 100));
    }
}

#[test]
fn a_block_as_high_as_the_screen_does_not_hide_the_rest() {
    let body = "<div style='height:100vh;background:#f00'></div>\
                <div style='height:5000px;background:#0f0'></div>\
                <div style='height:100px;background:#00f'></div>";
    // Qt loses the rest: issue #112.
    for backend in backends().iter().filter(|name| *name != "qt") {
        let picture = page_png(backend, &[], body);
        assert_eq!(picture.dimensions(), (1024, 768 + 5100));
        for (y, colour) in [
            (760, [255, 0, 0]),
            (775, [0, 255, 0]),
            (5760, [0, 255, 0]),
            (5860, [0, 0, 255]),
        ] {
            let pixel = picture.get_pixel(500, y);
            assert!(is_near(pixel, colour), "{backend}, {y}: {pixel:?}");
        }
    }
}

#[test]
fn scroll_bars_take_no_room_in_a_picture() {
    // With a style of their own they are there on every system.
    let body = "<style>::-webkit-scrollbar { width: 30px; background: #f00 }</style>\
                <div style='height:3000px;margin-left:50%;background:#00f'></div>";
    for backend in backends() {
        let picture = page_png(&backend, &["--height", "300"], body);
        for (x, colour) in [
            (505, [255, 255, 255]),
            (520, [0, 0, 255]),
            (1020, [0, 0, 255]),
        ] {
            let pixel = picture.get_pixel(x, 100);
            assert!(is_near(pixel, colour), "{backend}, {x}: {pixel:?}");
        }
    }
}

#[test]
fn scripts_can_be_disabled() {
    // Chrome refuses: see protection_a_backend_cannot_give_is_refused.
    for backend in backends().iter().filter(|name| *name != "chrome") {
        let pages = Pages::new();
        let page = pages.add(
            "page.html",
            "<p id=p>Before</p><div id=d style='height:200px;background:#f00'></div>\
             <script>p.textContent = 'After'; d.style.background = '#00f'</script>",
        );
        let args = ["--backend", backend, "--disable-javascript"];
        let doc = pdf(&args, &[&page, &pages.output("out.pdf")]);
        assert_eq!(text(&doc, 1), "Before", "{backend}");
        let picture = png(&args, &[&page, &pages.output("out.png")]);
        let colour = picture.get_pixel(100, 150);
        assert!(is_near(colour, [255, 0, 0]), "{backend}: {colour:?}");
    }
}

#[test]
fn the_title_option_is_followed() {
    for backend in backends() {
        let pages = Pages::new();
        let page = pages.add("page.html", "<p>Hello</p>");
        let args = ["--backend", &backend, "--title", "Prüfung"];
        let doc = pdf(&args, &[&page, &pages.output("out.pdf")]);
        let info = doc.trailer.get(b"Info").expect("Info");
        let info = doc.dereference(info).expect("Info").1;
        let title = info.as_dict().and_then(|info| info.get(b"Title"));
        let title = title.and_then(lopdf::decode_text_string);
        assert_eq!(title.expect("Title"), "Prüfung", "{backend}");
        assert_eq!(text(&doc, 1), "Hello", "{backend}");
    }
}

#[test]
fn paper_options_are_followed() {
    for backend in backends() {
        let print = |args: &[&str]| page_pdf(&backend, args, "<p>Hello</p>");
        assert_page_size(&print(&[]), A4);
        assert_page_size(&print(&["--orientation", "Landscape"]), (A4.1, A4.0));
        assert_page_size(&print(&["--page-size", "Letter"]), (612.0, 792.0));
        let custom = ["--page-width", "100mm", "--page-height", "50mm"];
        assert_page_size(&print(&custom), (283.5, 141.7));
    }
}

#[test]
fn margins_take_room_from_the_content() {
    // 200 mm of content fit between the default margins, not between these.
    let body = "<div style='height:200mm'>Hello</div>";
    let margins = ["--margin-top", "60mm", "--margin-bottom", "60mm"];
    for backend in backends() {
        assert_eq!(page_pdf(&backend, &[], body).get_pages().len(), 1);
        let doc = page_pdf(&backend, &margins, body);
        assert_eq!(doc.get_pages().len(), 2);
        assert_page_size(&doc, A4);
    }
}

#[test]
fn a_long_page_is_split_between_its_lines() {
    let lines: Vec<String> = (100..300).map(|n| format!("Line{n}")).collect();
    let body = format!(
        "<p>{}</p><p style='page-break-before:always'>End</p>",
        lines.join("<br>")
    );
    for backend in backends() {
        let doc = page_pdf(&backend, &[], &body);
        assert_page_size(&doc, A4);
        let pages: Vec<String> = doc.get_pages().keys().map(|n| text(&doc, *n)).collect();
        assert!((4..=9).contains(&pages.len()), "{pages:?}");
        // A line that is cut in two is on both pages.
        assert_eq!(pages.concat(), lines.concat() + "End");
        assert_eq!(pages[pages.len() - 1], "End");
    }
}

#[test]
fn paper_options_win_over_the_rules_of_the_page() {
    // The original does not know @page.
    let body = "<style>@page { size: A5; margin: 0 }</style>\
                <div style='height:200mm'>Hello</div>";
    let margins = ["--margin-top", "60mm", "--margin-bottom", "60mm"];
    let custom = ["--page-width", "200mm", "--page-height", "100mm"];
    for backend in backends() {
        let doc = page_pdf(&backend, &margins, body);
        assert_eq!(doc.get_pages().len(), 2);
        assert_page_size(&doc, A4);
        assert_page_size(&page_pdf(&backend, &custom, body), (566.9, 283.5));
    }
}

#[test]
#[cfg(target_os = "macos")]
fn webkit_uses_print_styles_only_when_asked() {
    // The other engines always use them: issue #102.
    for backend in backends().iter().filter(|name| *name == "webkit") {
        let body = "<style>@media print { #s { display: none } }\
                    @media screen { #p { display: none } }</style>\
                    <p id=s>Screen</p><p id=p>Print</p>";
        assert_eq!(text(&page_pdf(backend, &[], body), 1), "Screen");
        let doc = page_pdf(backend, &["--print-media-type"], body);
        assert_eq!(text(&doc, 1), "Print");
    }
}

#[test]
fn dialogs_do_not_stop_the_conversion() {
    let body = "<p id=p>Before</p><script>alert('Hello'); p.textContent = 'After'</script>";
    for backend in backends() {
        assert_eq!(text(&page_pdf(&backend, &[], body), 1), "After");
    }
}

/// The options a run said it does not follow.
fn reported(output: &Output) -> Vec<String> {
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .filter_map(|line| line.strip_prefix("Warning: "))
        .filter_map(|line| line.strip_suffix(" has no effect with this backend"))
        .map(String::from)
        .collect()
}

/// Give all `options`, and expect a report of those not in `followed`.
/// Each option is its arguments and the name it is reported by.
fn assert_reported(
    binary: &str,
    backend: &str,
    files: &[&Path],
    options: &[(&[&str], &str)],
    followed: &[&str],
) {
    let mut args = vec!["--backend", backend];
    args.extend(options.iter().flat_map(|(args, _)| args.iter()));
    let mut expected: Vec<&str> = options
        .iter()
        .map(|(_, name)| *name)
        .filter(|name| !followed.contains(name))
        .collect();
    expected.sort_unstable();
    assert_eq!(
        reported(&succeed(binary, &args, files)),
        expected,
        "{backend}"
    );

    args.push("--quiet");
    let output = succeed(binary, &args, files);
    assert!(reported(&output).is_empty(), "{backend} --quiet");

    let output = succeed(binary, &["--backend", backend], files);
    assert!(reported(&output).is_empty(), "{backend} without options");
}

#[test]
fn pdf_options_without_effect_are_reported() {
    const PAPER_SIZE: &str = "--page-size, --page-height, --page-width";
    let options: &[(&[&str], &str)] = &[
        (&["--cookie", "a", "b"], "--cookie"),
        (&["--copies", "2"], "--copies"),
        (&["--custom-header", "a", "b"], "--custom-header"),
        (&["--footer-right", "[page]"], "--footer-*"),
        (&["--grayscale"], "--grayscale"),
        (&["--header-left", "[title]"], "--header-*"),
        (&["--javascript-delay", "300"], "--javascript-delay"),
        (&["--lowquality"], "--lowquality"),
        (&["--margin-top", "20mm"], "--margin-*"),
        (&["--no-background"], "--no-background"),
        (&["--no-collate"], "--no-collate"),
        (&["--no-images"], "--no-images"),
        (
            &["--no-resolve-relative-links"],
            "--no-resolve-relative-links",
        ),
        (&["--no-stop-slow-scripts"], "--no-stop-slow-scripts"),
        (&["--orientation", "Landscape"], "--orientation"),
        (&["--page-size", "A5"], PAPER_SIZE),
        (&["--post", "a", "b"], "--post"),
        (&["--post-file", "a", "b"], "--post-file"),
        (&["--print-media-type"], "--print-media-type"),
        (&["--proxy", "127.0.0.1:9"], "--proxy"),
        (&["--run-script", "1"], "--run-script"),
        (&["--toc"], "--toc"),
        (&["--use-xserver"], "--use-xserver"),
        (&["--zoom", "2"], "--zoom"),
    ];
    // printpdf is in every build.
    let mut backends = backends();
    backends.push("printpdf".into());
    for backend in backends {
        let followed: &[&str] = match backend.as_str() {
            "chrome" | "webkit" => &[
                "--javascript-delay",
                "--margin-*",
                "--orientation",
                PAPER_SIZE,
                "--print-media-type",
            ],
            "qt" => &[
                "--javascript-delay",
                "--margin-*",
                "--no-background",
                "--no-images",
                "--orientation",
                PAPER_SIZE,
                "--print-media-type",
                "--run-script",
            ],
            "printpdf" => &[
                "--cookie",
                "--custom-header",
                "--footer-*",
                "--header-*",
                "--margin-*",
                "--orientation",
                PAPER_SIZE,
                "--proxy",
                "--toc",
            ],
            other => panic!("what does {other} follow?"),
        };
        let pages = Pages::new();
        // printpdf takes well-formed pages only.
        let page = pages.output("page.html");
        std::fs::write(&page, "<html><body><p>Hello</p></body></html>").expect("write page");
        assert_reported(
            env!("CARGO_BIN_EXE_wkhtmltopdf"),
            &backend,
            &[&page, &pages.output("out.pdf")],
            options,
            followed,
        );
    }
}

#[test]
fn image_options_without_effect_are_reported() {
    let options: &[(&[&str], &str)] = &[
        (&["--cookie", "a", "b"], "--cookie"),
        (&["--custom-header", "a", "b"], "--custom-header"),
        (&["--disable-smart-width"], "--disable-smart-width"),
        (&["--dpi", "200"], "--dpi"),
        (&["--height", "300"], "--height"),
        (&["--javascript-delay", "300"], "--javascript-delay"),
        (&["--proxy", "127.0.0.1:9"], "--proxy"),
        (&["--quality", "50"], "--quality"),
        (&["--transparent"], "--transparent"),
        (&["--width", "400"], "--width"),
    ];
    for backend in backends() {
        let followed = [
            "--disable-smart-width",
            "--height",
            "--javascript-delay",
            "--quality",
            "--width",
        ];
        let pages = Pages::new();
        let page = pages.add("page.html", "<p>Hello</p>");
        assert_reported(
            env!("CARGO_BIN_EXE_wkhtmltoimage"),
            &backend,
            &[&page, &pages.output("out.png")],
            options,
            &followed,
        );
    }
}

#[test]
fn protection_a_backend_cannot_give_is_refused() {
    for backend in backends() {
        let pages = Pages::new();
        let page = pages.add("page.html", "<p>Hello</p>");
        let out = pages.output("out");
        let to_pdf = env!("CARGO_BIN_EXE_wkhtmltopdf");
        let to_image = env!("CARGO_BIN_EXE_wkhtmltoimage");
        let mut refused = vec![(to_pdf, "--disable-local-file-access")];
        if backend == "chrome" {
            refused.push((to_pdf, "--disable-javascript"));
            refused.push((to_image, "--disable-javascript"));
        }
        for (binary, option) in refused {
            let output = run(binary, &["--backend", &backend, option], &[&page, &out]);
            assert_eq!(output.status.code(), Some(1), "{backend} {option}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains(option), "{backend}: {stderr}");
            assert!(!out.exists(), "{backend} {option}");
        }
    }
}

#[test]
fn a_pdf_goes_from_stdin_to_stdout() {
    // printpdf is in every build, and takes well-formed pages only.
    let page = "<html><body><p>Piped</p>\
                <script>console.log('Hello'); alert('Hello')</script></body></html>";
    let mut backends = backends();
    backends.push("printpdf".into());
    for backend in backends {
        let binary = env!("CARGO_BIN_EXE_wkhtmltopdf");
        let (output, document) = pipe(binary, &["--backend", &backend, "-", "-"], page);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        // Nothing else is on stdout.
        assert!(document.starts_with(b"%PDF-"), "{backend}");
        assert!(document.trim_ascii_end().ends_with(b"%%EOF"), "{backend}");
        let doc = Document::load_mem(&document).expect("a PDF");
        assert!(text(&doc, 1).starts_with("Piped"), "{backend}");
    }
}

#[test]
fn a_picture_goes_from_stdin_to_stdout() {
    let page = "<!DOCTYPE html><body style='margin:0'>\
                <div style='height:200px;background:#f00'></div>\
                <script>console.log('Hello')</script>";
    for backend in backends() {
        let binary = env!("CARGO_BIN_EXE_wkhtmltoimage");
        let args = ["--backend", &backend, "--format", "png", "-", "-"];
        let (output, document) = pipe(binary, &args, page);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{backend}: {stderr}");
        // Nothing else is on stdout: a PNG ends with an empty IEND chunk.
        assert!(document.starts_with(b"\x89PNG"), "{backend}");
        assert!(document.ends_with(b"IEND\xaeB\x60\x82"), "{backend}");
        let picture = image::load_from_memory(&document).expect("an image");
        let colour = *picture.to_rgb8().get_pixel(100, 100);
        assert!(is_near(&colour, [255, 0, 0]), "{backend}: {colour:?}");
    }
}

#[test]
fn nothing_is_on_stdout_after_an_error() {
    let missing = "missing-directory/missing.html";
    let mut backends = backends();
    backends.push("printpdf".into());
    for backend in backends {
        let binary = env!("CARGO_BIN_EXE_wkhtmltopdf");
        let (output, document) = pipe(binary, &["--backend", &backend, missing, "-"], "");
        assert_eq!(output.status.code(), Some(1), "{backend}");
        assert!(document.is_empty(), "{backend}");
    }
}

#[test]
fn a_missing_page_is_an_error() {
    for backend in backends() {
        let pages = Pages::new();
        let missing = pages.output("missing.html");
        let out = pages.output("out.pdf");
        let output = run(
            env!("CARGO_BIN_EXE_wkhtmltopdf"),
            &["--backend", &backend],
            &[&missing, &out],
        );
        assert_eq!(output.status.code(), Some(1), "{backend}");
        assert!(!out.exists(), "{backend}");
    }
}

// ---------------------------------------------------------------------------
// Qt WebEngine
// ---------------------------------------------------------------------------

#[cfg(feature = "qt-webkit")]
mod qt {
    use super::*;

    /// Without `--backend`: a build with Qt uses it.
    fn qt_pdf(args: &[&str], body: &str) -> Document {
        let pages = Pages::new();
        let page = pages.add("page.html", body);
        pdf(args, &[&page, &pages.output("out.pdf")])
    }

    #[test]
    fn is_the_default_and_prints_on_a4() {
        let doc = qt_pdf(&[], "<p>Hello</p>");
        let info = doc.trailer.get(b"Info").expect("Info");
        let info = doc.dereference(info).expect("Info").1;
        let producer = info.as_dict().and_then(|info| info.get(b"Producer"));
        let producer = producer.and_then(Object::as_str).expect("Producer");
        assert!(producer.starts_with(b"Skia/PDF"), "{producer:?}");
        assert_page_size(&doc, A4);
    }

    #[test]
    fn javascript_options_are_followed() {
        let body = "<p id=p>Before</p>\
                    <script>setTimeout(() => p.textContent = 'After', 1000)</script>";
        let doc = qt_pdf(&["--javascript-delay", "0"], body);
        assert_eq!(text(&doc, 1), "Before");
        let doc = qt_pdf(&["--javascript-delay", "2000"], body);
        assert_eq!(text(&doc, 1), "After");

        // Extra scripts run before the delay, so what they start can finish.
        let script = "setTimeout(() => p.textContent = 'Extra', 100)";
        let doc = qt_pdf(
            &["--run-script", script, "--javascript-delay", "1000"],
            "<p id=p>Before</p>",
        );
        assert_eq!(text(&doc, 1), "Extra");
    }

    #[test]
    fn timers_run_at_full_speed() {
        // In a hidden page each of these would wait for the next full second.
        let body = "<p id=p>0</p><script>let n = 0; const step = () => {\
                    p.textContent = ++n; if (n < 8) setTimeout(step, 50) };\
                    setTimeout(step, 50)</script>";
        let doc = qt_pdf(&["--javascript-delay", "2000"], body);
        assert_eq!(text(&doc, 1), "8");
    }

    #[test]
    fn window_status_is_waited_for() {
        let body = "<p id=p>Before</p><script>setTimeout(() => {\
                    p.textContent = 'After'; window.status = 'ready' }, 1000)</script>";
        let doc = qt_pdf(&["--window-status", "ready"], body);
        assert_eq!(text(&doc, 1), "After");
    }

    #[test]
    fn dialogs_are_answered() {
        let body = "<p id=p></p><script>alert('Hello');\
                    p.textContent = confirm('Sure?') + prompt('Name?', 'Me')</script>";
        assert_eq!(text(&qt_pdf(&[], body), 1), "trueMe");
    }
}
