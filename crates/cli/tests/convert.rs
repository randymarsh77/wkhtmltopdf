//! Runs the two binaries and looks at the documents they write.
//!
//! The engines to test are named by `WKHTMLTOPDF_TEST_BACKENDS`, separated by
//! commas.  An engine on that list has to work: a test never skips one because
//! it is missing.  Without the variable only Qt WebEngine is tested, in builds
//! that have it: the others need a display or a browser on the machine.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use lopdf::Document;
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
    let mut child = Command::new(binary)
        .args(args)
        .args(files)
        .stderr(Stdio::piped())
        .spawn()
        .expect("run the binary");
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
    use lopdf::Object;

    use super::*;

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

    fn assert_page_size(doc: &Document, page: u32, expected: (f32, f32)) {
        let size = page_size(doc, page);
        assert!(
            (size.0 - expected.0).abs() <= 1.0 && (size.1 - expected.1).abs() <= 1.0,
            "page {page} is {size:?} points, expected {expected:?}"
        );
    }

    /// Without `--backend`: a build with Qt uses it.
    fn qt_pdf(args: &[&str], body: &str) -> Document {
        let pages = Pages::new();
        let page = pages.add("page.html", body);
        pdf(args, &[&page, &pages.output("out.pdf")])
    }

    fn qt_png(args: &[&str], body: &str) -> image::RgbImage {
        let pages = Pages::new();
        let page = pages.add("page.html", body);
        png(args, &[&page, &pages.output("out.png")])
    }

    #[test]
    fn is_the_default_and_prints_on_a4() {
        let doc = qt_pdf(&[], "<p>Hello</p>");
        let info = doc.trailer.get(b"Info").expect("Info");
        let info = doc.dereference(info).expect("Info").1;
        let producer = info.as_dict().and_then(|info| info.get(b"Producer"));
        let producer = producer.and_then(Object::as_str).expect("Producer");
        assert!(producer.starts_with(b"Skia/PDF"), "{producer:?}");
        assert_page_size(&doc, 1, A4);
    }

    #[test]
    fn the_title_option_is_followed() {
        let doc = qt_pdf(&["--title", "Prüfung"], "<p>Hello</p>");
        let info = doc.trailer.get(b"Info").expect("Info");
        let info = doc.dereference(info).expect("Info").1;
        let title = info.as_dict().and_then(|info| info.get(b"Title"));
        let title = title.and_then(lopdf::decode_text_string);
        assert_eq!(title.expect("Title"), "Prüfung");
    }

    #[test]
    fn paper_options_are_followed() {
        let doc = qt_pdf(&["--orientation", "Landscape"], "<p>Hello</p>");
        assert_page_size(&doc, 1, (A4.1, A4.0));
        let doc = qt_pdf(&["--page-size", "Letter"], "<p>Hello</p>");
        assert_page_size(&doc, 1, (612.0, 792.0));
        let custom = ["--page-width", "100mm", "--page-height", "50mm"];
        assert_page_size(&qt_pdf(&custom, "<p>Hello</p>"), 1, (283.5, 141.7));
    }

    #[test]
    fn margins_take_room_from_the_content() {
        // 200 mm of content fit between the default margins, not between these.
        let body = "<div style='height:200mm'>Hello</div>";
        assert_eq!(qt_pdf(&[], body).get_pages().len(), 1);
        let margins = ["--margin-top", "60mm", "--margin-bottom", "60mm"];
        let doc = qt_pdf(&margins, body);
        assert_eq!(doc.get_pages().len(), 2);
        assert_page_size(&doc, 1, A4);
    }

    #[test]
    fn javascript_options_are_followed() {
        let body = "<p id=p>Before</p><script>p.textContent = 'After'</script>";
        let doc = qt_pdf(&["--disable-javascript"], body);
        assert_eq!(text(&doc, 1), "Before");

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

    #[test]
    fn a_picture_is_as_large_as_the_page() {
        let picture = qt_png(&[], "<div style='height:300px'></div>");
        assert_eq!(picture.dimensions(), (1024, 300));

        // Taller than anything a screen or a graphics card has room for.
        let tall = "<div style='height:19990px'></div>\
                    <div style='height:10px;background:#f00'></div>";
        let picture = qt_png(&["--width", "200"], tall);
        assert_eq!(picture.dimensions(), (200, 20000));
        assert!(is_near(picture.get_pixel(100, 19995), [255, 0, 0]));
        assert!(is_near(picture.get_pixel(100, 19980), [255, 255, 255]));
    }

    #[test]
    fn picture_size_options_are_followed() {
        let wide = "<div style='height:100px;width:600px'></div>";
        let picture = qt_png(&["--width", "400"], wide);
        assert_eq!(picture.dimensions(), (600, 100));
        let picture = qt_png(&["--width", "400", "--disable-smart-width"], wide);
        assert_eq!(picture.dimensions(), (400, 100));
        let picture = qt_png(&["--width", "400", "--height", "250"], "<p>Hello</p>");
        assert_eq!(picture.dimensions(), (400, 250));
    }

    #[test]
    fn options_without_effect_are_reported() {
        let pages = Pages::new();
        let page = pages.add("page.html", "<p>Hello</p>");
        let out = pages.output("out.pdf");
        let binary = env!("CARGO_BIN_EXE_wkhtmltopdf");
        let args = ["--toc", "--footer-right", "[page]", "--grayscale"];

        let output = succeed(binary, &args, &[&page, &out]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        for option in ["--toc", "--footer-*", "--grayscale"] {
            let warning = format!("Warning: {option} has no effect");
            assert!(stderr.contains(&warning), "no {warning:?} in {stderr:?}");
        }

        let output = succeed(binary, &["--margin-top", "20mm"], &[&page, &out]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains("Warning:"), "{stderr:?}");
    }

    #[test]
    fn protection_it_cannot_give_is_refused() {
        let pages = Pages::new();
        let page = pages.add("page.html", "<p>Hello</p>");
        let out = pages.output("out.pdf");
        let output = run(
            env!("CARGO_BIN_EXE_wkhtmltopdf"),
            &["--disable-local-file-access"],
            &[&page, &out],
        );
        assert_eq!(output.status.code(), Some(1));
        assert!(!out.exists());
    }
}
