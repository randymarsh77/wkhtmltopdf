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

use lopdf::content::Content;
use lopdf::{Dictionary, Document, Object};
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

/// Where the green shapes are on a page: left, top, width and height in points.
fn green_box(doc: &Document, page: u32) -> [f32; 4] {
    let is_green = |[r, g, b]: [f32; 3]| g > 0.4 && r.max(b) < 0.4;
    filled_box(doc, page, is_green).expect("nothing is green")
}

/// The same for shapes of any colour.  `None` if there are none.
fn filled_box(doc: &Document, page: u32, is_wanted: fn([f32; 3]) -> bool) -> Option<[f32; 4]> {
    let id = doc.get_pages()[&page];
    let (own, inherited) = doc.get_page_resources(id).expect("resources");
    let inherited = inherited.first().map(|id| doc.get_dictionary(*id));
    let resources = own.unwrap_or_else(|| inherited.expect("resources").expect("a dictionary"));
    let mut points = Vec::new();
    let start = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    find_filled(
        doc,
        &doc.get_page_content(id),
        resources,
        start,
        is_wanted,
        &mut points,
    );
    if points.is_empty() {
        return None;
    }
    let side = |of: fn(f32, f32) -> f32, axis: usize| {
        let values = points.iter().map(|point: &[f32; 2]| point[axis]);
        values.reduce(of).expect("a point")
    };
    let (left, top) = (side(f32::min, 0), side(f32::max, 1));
    Some([
        left,
        page_size(doc, page).1 - top,
        side(f32::max, 0) - left,
        top - side(f32::min, 1),
    ])
}

/// Follow the drawing in `content`, and collect the corners of what is filled
/// with a colour.
fn find_filled(
    doc: &Document,
    content: &[u8],
    resources: &Dictionary,
    mut matrix: [f32; 6],
    is_wanted: fn([f32; 3]) -> bool,
    points: &mut Vec<[f32; 2]>,
) {
    let concat = |m: &[f32], n: [f32; 6]| {
        [
            m[0] * n[0] + m[1] * n[2],
            m[0] * n[1] + m[1] * n[3],
            m[2] * n[0] + m[3] * n[2],
            m[2] * n[1] + m[3] * n[3],
            m[4] * n[0] + m[5] * n[2] + n[4],
            m[4] * n[1] + m[5] * n[3] + n[5],
        ]
    };
    let floats = |values: &[Object]| -> Vec<f32> {
        values.iter().flat_map(|value| value.as_float()).collect()
    };
    let mut is_filled = is_wanted([0.0; 3]);
    let mut saved = Vec::new();
    let mut path = Vec::new();
    for operation in Content::decode(content).expect("content").operations {
        let n = floats(&operation.operands);
        let mut add = |x: f32, y: f32| {
            let [a, b, c, d, e, f] = matrix;
            path.push([a * x + c * y + e, b * x + d * y + f]);
        };
        match operation.operator.as_str() {
            "q" => saved.push((matrix, is_filled)),
            "Q" => (matrix, is_filled) = saved.pop().expect("something to restore"),
            "cm" => matrix = concat(&n, matrix),
            "rg" | "sc" | "scn" if n.len() == 3 => is_filled = is_wanted([n[0], n[1], n[2]]),
            "g" | "sc" | "scn" if n.len() == 1 => is_filled = is_wanted([n[0]; 3]),
            "sc" | "scn" | "k" | "cs" => is_filled = false,
            "m" | "l" => add(n[0], n[1]),
            "re" => {
                add(n[0], n[1]);
                add(n[0] + n[2], n[1] + n[3]);
            }
            "f" | "F" | "f*" | "B" | "B*" if is_filled => points.append(&mut path),
            "f" | "F" | "f*" | "B" | "B*" | "S" | "n" => path.clear(),
            "Do" => {
                let name = operation.operands[0].as_name().expect("a name");
                let objects = doc.get_dict_in_dict(resources, b"XObject");
                let object = objects.and_then(|objects| objects.get(name));
                let object = doc.dereference(object.expect("the object")).expect("it").1;
                let form = object.as_stream().expect("a stream");
                if form.dict.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"Form") {
                    continue;
                }
                let own = form.dict.get(b"Matrix").and_then(Object::as_array);
                let matrix = own.map_or(matrix, |own| concat(&floats(own), matrix));
                let content = form.get_plain_content().expect("content");
                let resources = doc.get_dict_in_dict(&form.dict, b"Resources");
                let resources = resources.expect("resources");
                find_filled(doc, &content, resources, matrix, is_wanted, points);
            }
            _ => {}
        }
    }
}

/// The words in the headers and footers of a page, without the spaces.  They are
/// drawings of their own: first the texts, then an HTML header and footer.
fn bands(doc: &Document, page: u32) -> Vec<String> {
    let id = doc.get_pages()[&page];
    // A page without headers and footers may have neither.
    let resources = doc.get_page_resources(id).expect("resources").0;
    let forms = resources.and_then(|own| doc.get_dict_in_dict(own, b"XObject").ok());
    let Some(forms) = forms else {
        return Vec::new();
    };
    let stamps = (0..).map_while(|index| forms.get(format!("WkStamp{index}").as_bytes()).ok());
    let stamps = stamps.map(|form| {
        let form = doc.dereference(form).expect("a drawing").1;
        let form = form.as_stream().expect("a stream").clone();
        // A page with nothing else.
        let mut doc = doc.clone();
        let resources = form.dict.get(b"Resources").expect("resources").clone();
        let content = doc.add_object(form);
        let page_dict = doc.get_dictionary_mut(id).expect("page");
        page_dict.set("Contents", content);
        page_dict.set("Resources", resources);
        text(&doc, page)
    });
    stamps.collect()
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

/// An engine that takes the page for hidden leaves animations at their start, where
/// much of a page that fades in cannot be seen.
#[test]
fn animations_run() {
    let body = "<style>\
         @keyframes turn { from { background: #f00 } to { background: #00f } }\
         div { height: 100px; background: #f00 }\
         #css { animation: turn .3s forwards }\
         </style><div id=css></div><div id=script></div><p id=p></p><script>\
         const say = (word) => p.append(word + ' ');\
         say(document.visibilityState);\
         css.onanimationend = () => say('turned');\
         let frames = 0;\
         const draw = () => {\
           if (++frames < 10) return requestAnimationFrame(draw);\
           script.style.background = '#00f';\
           say('drawn');\
         };\
         draw()</script>";
    let args = ["--javascript-delay", "2000"];
    for backend in backends() {
        let text = text(&page_pdf(&backend, &args, body), 1);
        for word in ["visible", "turned", "drawn"] {
            assert!(text.contains(word), "{backend}: {word} is not in {text}");
        }
        let picture = page_png(&backend, &args, body);
        for y in [58, 158] {
            let colour = picture.get_pixel(100, y);
            assert!(is_near(colour, [0, 0, 255]), "{backend}: {colour:?} at {y}");
        }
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
    for backend in backends() {
        let body = "<div style='height:1500px;width:600px'></div>";
        let args = ["--width", "400", "--disable-javascript"];
        assert_eq!(page_png(&backend, &args, body).dimensions(), (600, 1500));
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
    for backend in &backends() {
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

        // Those given for the page do not run either, and no status comes.
        let args = ["--run-script", "p.textContent = 'Extra'"];
        let args = [&args[..], &["--window-status", "ready"]].concat();
        let args = [&["--disable-javascript"], &args[..]].concat();
        let doc = page_pdf(backend, &args, "<p id=p>Before</p>");
        assert_eq!(text(&doc, 1), "Before", "{backend}");
    }
}

#[test]
fn scripts_can_be_disabled_in_frames() {
    let frame = "<p id=p>Before</p><script>p.textContent = 'After'</script>";
    let server = serve(vec![("/frame.html", "text/html", frame.into())]);
    // Another host, and a sandboxed frame: browsers give them processes of their own.
    let other_host = server.replace("127.0.0.1", "localhost");
    let body = format!(
        "<iframe src='{server}/frame.html'></iframe>\
         <iframe src='{other_host}/frame.html'></iframe>\
         <iframe sandbox='allow-scripts' src='{server}/frame.html'></iframe>"
    );
    let page = serve(vec![("/", "text/html", format!("<!DOCTYPE html>{body}"))]);
    for backend in backends() {
        for (args, word) in [(&[][..], "After"), (&["--disable-javascript"], "Before")] {
            let pages = Pages::new();
            let args = [&["--backend", &backend], args].concat();
            let doc = pdf(&args, &[Path::new(&page), &pages.output("out.pdf")]);
            assert_eq!(text(&doc, 1), word.repeat(3), "{backend} {args:?}");
        }
    }
}

#[test]
fn extra_scripts_run_before_the_delay() {
    // So what they start can finish.
    let args = [
        "--run-script",
        "const words = ['Extra']; d.style.background = '#0f0'",
        "--run-script",
        "words.push('Words'); setTimeout(() => p.textContent = words.join(''), 100)",
        "--javascript-delay",
        "1000",
    ];
    let body = "<div id=d style='height:200px;background:#f00'></div><p id=p>Before</p>";
    for backend in backends() {
        let doc = page_pdf(&backend, &args, body);
        assert_eq!(text(&doc, 1), "ExtraWords", "{backend}");
        let picture = page_png(&backend, &args, body);
        let colour = picture.get_pixel(100, 150);
        assert!(is_near(colour, [0, 255, 0]), "{backend}: {colour:?}");
    }
}

#[test]
fn extra_scripts_that_fail_are_reported() {
    // Qt does not say what comes of them.
    for backend in backends().iter().filter(|name| *name != "qt") {
        let pages = Pages::new();
        let page = pages.add("page.html", "<p id=p>Before</p>");
        for (binary, out) in [
            (env!("CARGO_BIN_EXE_wkhtmltopdf"), "out.pdf"),
            (env!("CARGO_BIN_EXE_wkhtmltoimage"), "out.png"),
        ] {
            // The value of the last one cannot be handed over, which is no failure.
            let args = ["nowhere.x = 1", "throw 'a word'", "document.body"];
            let args = args.map(|script| ["--run-script", script]).concat();
            let args = [&["--backend", backend], &args[..]].concat();
            let output = succeed(binary, &args, &[&page, &pages.output(out)]);
            let stderr = String::from_utf8_lossy(&output.stderr);
            let warnings: Vec<_> = stderr
                .lines()
                .filter(|l| l.contains("--run-script"))
                .collect();
            let [first, second] = warnings[..] else {
                panic!("{backend}: {stderr}");
            };
            assert!(first.contains("nowhere"), "{backend}: {first}");
            assert!(second.contains("a word"), "{backend}: {second}");
        }
    }
}

#[test]
fn window_status_is_waited_for() {
    // Longer than the delay.
    let body = "<div id=d style='height:200px;background:#f00'></div><p id=p>Before</p>\
                <script>window.status = 'busy'; setTimeout(() => {\
                p.textContent = 'After'; d.style.background = '#0f0';\
                window.status = 'ready' }, 1500)</script>";
    let args = ["--window-status", "ready"];
    for backend in backends() {
        assert_eq!(text(&page_pdf(&backend, &args, body), 1), "After");
        let picture = page_png(&backend, &args, body);
        let colour = picture.get_pixel(100, 150);
        assert!(is_near(colour, [0, 255, 0]), "{backend}: {colour:?}");
    }
}

#[test]
fn window_status_can_be_that_of_the_next_page() {
    let first = "<!DOCTYPE html><p>First</p><script>\
                 setTimeout(() => location.href = '/next.html', 300)</script>";
    let next = "<!DOCTYPE html><p>Next</p><script>\
                setTimeout(() => window.status = 'ready', 300)</script>";
    let server = serve(vec![
        ("/", "text/html", first.into()),
        ("/next.html", "text/html", next.into()),
    ]);
    for backend in backends() {
        let pages = Pages::new();
        let args = ["--backend", &backend, "--window-status", "ready"];
        let doc = pdf(&args, &[Path::new(&server), &pages.output("out.pdf")]);
        assert_eq!(text(&doc, 1), "Next", "{backend}");
    }
}

#[test]
fn extra_scripts_are_for_the_page_only() {
    for backend in backends() {
        let pages = Pages::new();
        let page = pages.add("page.html", "<h1 id=h>Before</h1>");
        let header = pages.add("header.html", "<h1 id=h>Header</h1>");
        let output = pages.output("out.pdf");
        let script = "h.textContent = 'Page'; window.status = 'ready'";
        let args = ["--backend", &backend, "--run-script", script];
        let args = [&args[..], &["--window-status", "ready", "--header-html"]].concat();
        // The table of contents would wait forever for a status.
        let files: &[&Path] = &[&header, Path::new("toc"), &page, &output];
        let doc = pdf(&args, files);
        assert_eq!(text(&doc, 2), "Page", "{backend}");
        assert_eq!(bands(&doc, 2), ["Header"], "{backend}");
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
        // In any case, as the original takes it.
        assert_page_size(&print(&["-O", "landscape"]), (A4.1, A4.0));
        assert_page_size(&print(&["--page-size", "Letter"]), (612.0, 792.0));
        assert_page_size(&print(&["--page-size", "folio"]), (595.3, 935.4));
        assert_page_size(&print(&["--page-size", "Ledger"]), (1224.0, 792.0));
        let custom = ["--page-width", "100mm", "--page-height", "50mm"];
        assert_page_size(&print(&custom), (283.5, 141.7));
    }
}

#[test]
fn values_that_cannot_be_read_are_errors() {
    let pages = Pages::new();
    let page = pages.add("page.html", "<p>Hello</p>");
    let out = pages.output("out.pdf");
    for (option, value) in [
        ("--page-size", "A44"),
        ("--page-width", "wide"),
        ("--margin-top", "10 parsecs"),
        ("--orientation", "sideways"),
        ("--proxy", "proxy:port"),
    ] {
        let binary = env!("CARGO_BIN_EXE_wkhtmltopdf");
        let output = run(binary, &[option, value], &[&page, &out]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{option} {value}");
        assert!(stderr.contains(option), "{stderr}");
        assert!(!out.exists(), "{option} {value}");
    }
}

/// Lengths on paper, measured with wkhtmltopdf 0.12.6.1.
#[test]
fn a_page_is_printed_as_large_as_by_the_original() {
    let green = |width: i32| {
        format!(
            "<div style='width:400px;height:300px;background:#0a0'></div>\
             <div style='width:{width}px;height:10px;background:#00a'></div>"
        )
    };
    let points: &[(&[&str], i32, f32)] = &[
        (&[], 400, 0.6),
        (&["--disable-smart-shrinking"], 400, 0.75),
        (&["--zoom", "2"], 400, 1.2),
        (&["--zoom", "0.5"], 400, 0.3),
        (&["--zoom", "1.5", "--disable-smart-shrinking"], 400, 1.125),
        // More than Chrome's own limit.
        (&["--zoom", "2.9", "--orientation", "Landscape"], 400, 1.74),
        (&["--page-size", "A5"], 400, 0.6),
        // What is wider than the paper is shrunk to fit, down to a limit.
        (&[], 800, 0.6),
        (&[], 1000, 0.538),
        (&[], 1200, 0.449),
        (&[], 1500, 0.375),
        (&[], 4000, 0.375),
        (&["--disable-smart-shrinking"], 1000, 0.75),
        (&["--disable-smart-shrinking"], 4000, 0.75),
    ];
    for backend in backends() {
        for (args, width, pixel) in points {
            let doc = page_pdf(&backend, args, &green(*width));
            let actual = green_box(&doc, 1);
            // The margins of 10 mm, and a size that is right to 1%.  WebKit
            // prints whole pixels of a page, and leaves the rest at the top.
            let expected = [28.3, 28.3, 400.0 * pixel, 300.0 * pixel];
            let tolerance = [1.0, 3.0 * pixel, 4.0 * pixel, 3.0 * pixel];
            for ((actual, expected), tolerance) in actual.iter().zip(expected).zip(tolerance) {
                assert!(
                    (actual - expected).abs() <= tolerance.max(1.0),
                    "{backend} {args:?}, {width} px wide: {actual} instead of {expected}"
                );
            }
        }
    }
}

#[test]
fn a_long_page_has_as_many_pages_as_with_the_original() {
    // Of 20 px each, whatever the font.
    let lines = "<div style='height:20px;background:#0a0'>Line</div>".repeat(400);
    for backend in backends() {
        assert_eq!(page_pdf(&backend, &[], &lines).get_pages().len(), 7);
        let doc = page_pdf(&backend, &["--disable-smart-shrinking"], &lines);
        assert_eq!(doc.get_pages().len(), 8);
    }
}

#[test]
fn a_zoom_that_shows_nothing_is_an_error() {
    let pages = Pages::new();
    let page = pages.add("page.html", "<p>Hello</p>");
    let out = pages.output("out.pdf");
    for backend in backends() {
        let args = ["--backend", &backend, "--zoom", "0"];
        let output = run(env!("CARGO_BIN_EXE_wkhtmltopdf"), &args, &[&page, &out]);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{backend}");
        assert!(stderr.contains("--zoom"), "{backend}: {stderr}");
    }
}

#[test]
fn margins_take_room_from_the_content() {
    // 1000 px of content fit between the default margins, not between these.
    let body = "<div style='height:1000px'>Hello</div>";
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
                <div style='height:1000px'>Hello</div>";
    let margins = ["--margin-top", "60mm", "--margin-bottom", "60mm"];
    let custom = ["--page-width", "200mm", "--page-height", "100mm"];
    for backend in backends() {
        let doc = page_pdf(&backend, &margins, body);
        assert_eq!(doc.get_pages().len(), 2);
        assert_page_size(&doc, A4);
        assert_page_size(&page_pdf(&backend, &custom, body), (566.9, 283.5));
    }
}

/// Style sheet for [`MEDIA_BODY`]: each paragraph is there with one media type.
const MEDIA_STYLES: &str = "@media print { #s1 { display: none } }\
    @media ONLY SCREEN and (min-width: 1px) { #p1 { display: none } }\
    @media not print { #p2 { display: none } }\
    @media (max-width: 1px), not screen { #s2 { display: none } }\
    @media all { @supports (display: block) { @media print { #s3 { display: none } } } }\
    @media screen, print { #never { display: none } }";
const MEDIA_BODY: &str = "<p id=s1>S1</p><p id=s2>S2</p><p id=s3>S3</p>\
    <p id=p1>P1</p><p id=p2>P2</p><p id=never>Never</p>";

/// Convert a page that has [`MEDIA_STYLES`] with each media type.
fn assert_media_types(backend: &str, args: &[&str], page: &Path) {
    let pages = Pages::new();
    let out = pages.output("out.pdf");
    for (option, expected) in [
        ("--no-print-media-type", "S1S2S3"),
        ("--print-media-type", "P1P2"),
    ] {
        println!("{backend} {option}");
        let args = [&["--backend", backend, option], args].concat();
        let output = succeed(env!("CARGO_BIN_EXE_wkhtmltopdf"), &args, &[page, &out]);
        let doc = Document::load(&out).expect("a PDF");
        assert_eq!(text(&doc, 1), expected, "{backend} {option}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains("Warning"), "{backend} {option}: {stderr}");
    }
}

/// Draw the first page of a PDF as the system's own viewer does, a pixel for each
/// point.
#[cfg(target_os = "macos")]
fn draw(pdf: &Path) -> image::RgbImage {
    let png = pdf.with_extension("png");
    let status = Command::new("sips")
        .args(["-s", "format", "png", "--matchTo"])
        // Otherwise it has the colours of the screen.
        .arg("/System/Library/ColorSync/Profiles/sRGB Profile.icc")
        .arg(pdf)
        .arg("--out")
        .arg(&png)
        .stdout(Stdio::null())
        .status()
        .expect("run sips");
    assert!(status.success(), "sips ended with {status}");
    let picture = image::open(&png).expect("a picture").to_rgba8();
    let (width, height) = picture.dimensions();
    let mut paper = image::RgbaImage::from_pixel(width, height, image::Rgba([255; 4]));
    image::imageops::overlay(&mut paper, &picture, 0, 0);
    image::DynamicImage::from(paper).to_rgb8()
}

/// The PDF writer of macOS knows neither CSS masks nor the opacity of gradients, and
/// its viewer does not find soft masks where others do.
#[cfg(target_os = "macos")]
#[test]
fn masks_and_transparent_gradients_look_as_on_the_screen() {
    const WHITE: [u8; 3] = [255; 3];
    const RED: [u8; 3] = [255, 0, 0];
    const BLUE: [u8; 3] = [0, 0, 255];
    const PALE_RED: [u8; 3] = [255, 128, 128];
    const PALE_BLUE: [u8; 3] = [128, 128, 255];

    // Each is 200 x 100 pixels: its style, what is in it, and the colours at some
    // places in it.
    type Box = (&'static str, &'static str, &'static [(u32, u32, [u8; 3])]);
    let boxes: &[Box] = &[
        (
            "background: linear-gradient(90deg, #f00, transparent)",
            "",
            &[(5, 50, RED), (100, 50, PALE_RED), (195, 50, WHITE)],
        ),
        (
            "background: linear-gradient(90deg, #f00, transparent) 0 0/40px 100%",
            "",
            &[
                (90, 50, [255, 64, 64]),
                (100, 50, PALE_RED),
                (110, 50, [255, 191, 191]),
            ],
        ),
        (
            "background: #00f; -webkit-mask: linear-gradient(90deg, #000, transparent)",
            "",
            &[(5, 50, BLUE), (100, 50, PALE_BLUE), (195, 50, WHITE)],
        ),
        // An icon.  No browser takes one from another local file.
        (
            "background: #00f; -webkit-mask: center/contain no-repeat url(data:image/svg+xml,%3Csvg\
                %20xmlns=%22http://www.w3.org/2000/svg%22%20viewBox=%220%200%2040%2040%22%3E\
                %3Ccircle%20cx=%2220%22%20cy=%2220%22%20r=%2215%22/%3E%3C/svg%3E)",
            "",
            &[(100, 50, BLUE), (55, 5, WHITE), (10, 50, WHITE)],
        ),
        // A mask in something that is half transparent, with a gradient in it.
        (
            "opacity: 0.5",
            "<div style='height: 100px; background: linear-gradient(90deg, #f00, transparent);
                -webkit-mask: linear-gradient(#000 50%, transparent 50%)'></div>",
            &[(5, 25, PALE_RED), (195, 25, WHITE), (5, 75, WHITE)],
        ),
        // Only the letter has the gradient.
        (
            "background: linear-gradient(#f00, #f00); -webkit-background-clip: text;
                color: transparent; font: 100px/100px Menlo",
            "\u{2588}",
            &[(20, 50, RED), (150, 50, WHITE)],
        ),
        (
            "background: #00f; clip-path: url(#clip)",
            "",
            &[(25, 50, BLUE), (150, 50, WHITE)],
        ),
        // The last thing in a group is no mask if nobody said so.
        (
            "opacity: 0.5; background: #f00",
            "<svg width=100 height=100><g style='isolation: isolate'>
                <rect width=100 height=100 fill='#00f' /></g></svg>",
            &[(50, 50, PALE_BLUE), (150, 50, PALE_RED)],
        ),
        (
            "background: #f00",
            "<div class=fade></div>",
            &[(5, 50, RED), (100, 50, PALE_RED), (195, 50, WHITE)],
        ),
    ];
    let mut body = String::from(
        "<style>
            .box { position: absolute; width: 200px; height: 100px }
            .fade { position: relative; height: 100px }
            .fade::after { content: ''; position: absolute; inset: 0;
                background: linear-gradient(90deg, transparent, #fff) }
        </style>
        <svg width=0 height=0><clipPath id=clip><circle cx=25 cy=50 r=20 /></clipPath></svg>",
    );
    let place = |index: usize| ((index % 2 * 220) as u32, (index / 2 * 110 + 50) as u32);
    for (index, (style, content, _)) in boxes.iter().enumerate() {
        let (left, top) = place(index);
        body += &format!(
            "<div class=box style=\"left: {left}px; top: {top}px; {style}\">{content}</div>"
        );
    }
    // A heading has a mark in the PDF, which is in its mask as well.
    body += "<h1 class=box style='left: 0; top: 700px; margin: 0; background: #00f;
        -webkit-mask: linear-gradient(90deg, #000, transparent)'>H</h1>";

    if !backends().iter().any(|backend| backend == "webkit") {
        return;
    }
    let pages = Pages::new();
    let page = pages.add("page.html", &body);
    let band = "<div style='height: 20px; background: linear-gradient(90deg, #f00, transparent)'>";
    let header = pages.add("header.html", band);
    let header = header.to_str().expect("a path");
    for (args, zoom) in [
        (&["--margin-top", "20mm"][..], 1.0),
        (&["--margin-top", "20mm", "--zoom", "1.2"], 1.2),
        (&["--margin-top", "20mm", "--header-html", header], 1.0),
    ] {
        println!("{args:?}");
        let out = pages.output("out.pdf");
        let args = [&["--backend", "webkit"], args].concat();
        pdf(&args, &[&page, &out]);
        let picture = draw(&out);
        // How large the original prints a pixel: see scale.rs in the core crate.
        let points = zoom * 72.0 / 96.0 * 0.8005688;
        let colour_at = |x: u32, y: u32| {
            let x = 10.0 * 72.0 / 25.4 + f64::from(x) * points;
            let y = 20.0 * 72.0 / 25.4 + f64::from(y) * points;
            *picture.get_pixel(x as u32, y as u32)
        };
        let check = |what: &str, x: u32, y: u32, expected: [u8; 3]| {
            let colour = colour_at(x, y);
            assert!(
                is_near(&colour, expected),
                "{what}: {colour:?} at {x}, {y}, and not {expected:?}"
            );
        };
        for (index, (style, _, colours)) in boxes.iter().enumerate() {
            let (left, top) = place(index);
            for (x, y, expected) in *colours {
                check(style, left + x, top + y, *expected);
            }
        }
        check("heading", 100, 780, PALE_BLUE);
        check("heading", 195, 780, WHITE);
        if args.contains(&"--header-html") {
            // It ends where the page starts.
            let y = (20.0 * 72.0 / 25.4 - 6.0) as u32;
            let colours = [40, 297, 555].map(|x| *picture.get_pixel(x, y));
            for (colour, expected) in colours.iter().zip([RED, PALE_RED, WHITE]) {
                assert!(
                    is_near(colour, expected),
                    "header: {colour:?}, {expected:?}"
                );
            }
        }
    }
}

#[test]
fn print_styles_apply_only_when_asked() {
    for backend in backends() {
        let pages = Pages::new();
        let page = pages.add(
            "page.html",
            &format!("<style>{MEDIA_STYLES}</style>{MEDIA_BODY}"),
        );
        assert_media_types(&backend, &[], &page);
        // Chrome refuses: see protection_a_backend_cannot_give_is_refused.
        if backend != "chrome" {
            assert_media_types(&backend, &["--disable-javascript"], &page);
        }
    }
}

#[test]
fn print_styles_in_other_files_apply_only_when_asked() {
    // A local page may not read the style sheets it uses.
    let picture =
        image::RgbImage::from_fn(8, 8, |x, y| image::Rgb([x as u8 * 30, y as u8 * 30, 0]));
    for backend in backends() {
        let pages = Pages::new();
        std::fs::create_dir(pages.output("styles")).expect("a directory");
        for (name, css) in [
            (
                "linked.css",
                "/* @import 'missing.css'; */ @import 'imported.css' all;\n\
                 @import url(print.css) print;\n\
                 #s1 { background: url('picture.png') }",
            ),
            ("imported.css", MEDIA_STYLES),
            ("print.css", "#s1, #s2, #s3 { display: none }"),
            ("screen.css", "#p1, #p2 { display: none }"),
        ] {
            std::fs::write(pages.output("styles").join(name), css).expect("write styles");
        }
        let picture_file = pages.output("styles").join("picture.png");
        picture.save(picture_file).expect("write the picture");
        let page = pages.add(
            "page.html",
            &format!(
                "<link rel=stylesheet href=styles/linked.css>\
                 <link rel=stylesheet href=styles/print.css media=print>\
                 <style>@import 'styles/screen.css' screen;</style>{MEDIA_BODY}"
            ),
        );
        assert_media_types(&backend, &[], &page);

        // URLs in a style sheet still count from where it was.
        let doc = pdf(&["--backend", &backend], &[&page, &pages.output("out.pdf")]);
        let has_picture = doc.objects.values().any(|object| {
            let stream = object.as_stream();
            stream.is_ok_and(|stream| {
                let subtype = stream.dict.get(b"Subtype").and_then(Object::as_name);
                subtype.is_ok_and(|name| name == b"Image")
            })
        });
        assert!(has_picture, "{backend}");
    }
}

/// Serve files over HTTP for as long as the test runs, and give the address.
fn serve(files: Vec<(&'static str, &'static str, String)>) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let address = listener.local_addr().expect("its address");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let files = files.clone();
            // Browsers open connections that they do not use.
            std::thread::spawn(move || {
                let mut request = String::new();
                let mut reader = std::io::BufReader::new(&stream);
                let read = std::io::BufRead::read_line(&mut reader, &mut request);
                let Some(path) = request.split(' ').nth(1) else {
                    return;
                };
                read.expect("a request");
                // Closing with a part of it unread would lose the response.
                let mut line = String::new();
                while std::io::BufRead::read_line(&mut reader, &mut line).is_ok_and(|n| n > 2) {
                    line.clear();
                }
                if path.starts_with("/slow") {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
                let file = files.iter().find(|(name, ..)| *name == path);
                let (status, kind, body) = match file {
                    Some((_, kind, body)) => ("200 OK", *kind, body.as_str()),
                    None => ("404 Not Found", "text/plain", ""),
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\n\
                     Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            });
        }
    });
    format!("http://{address}")
}

#[test]
fn print_styles_from_another_server_apply_only_when_asked() {
    // Without CORS headers a page may not read them.
    let styles = serve(vec![
        (
            "/style.css",
            "text/css",
            "@import '/imported.css?a;b';".into(),
        ),
        (
            "/imported.css?a;b",
            "text/css; charset=utf-8",
            MEDIA_STYLES.into(),
        ),
    ]);
    let body =
        format!("<!DOCTYPE html><link rel=stylesheet href='{styles}/style.css'>{MEDIA_BODY}");
    let page = serve(vec![("/", "text/html", body)]);
    for backend in backends() {
        assert_media_types(&backend, &[], Path::new(&page));
    }
}

#[test]
fn a_local_page_gets_its_parts_from_a_server() {
    let server = serve(vec![
        ("/style.css", "text/css", "p { height: 40px }".into()),
        (
            "/picture.svg",
            "image/svg+xml",
            "<svg xmlns='http://www.w3.org/2000/svg' width='100' height='100'>\
             <rect width='100' height='100' fill='#0f0'/></svg>"
                .into(),
        ),
        (
            "/script.js",
            "text/javascript",
            "p.textContent = 'After'".into(),
        ),
    ]);
    let body = format!(
        "<style>p {{ height: 0; margin: 0 }} img {{ display: block }}</style>\
         <link rel=stylesheet href='{server}/style.css'>\
         <p id=p>Before</p><img src='{server}/picture.svg'>\
         <script src='{server}/script.js'></script>"
    );
    for backend in backends() {
        for args in [&[][..], &["--print-media-type"]] {
            let doc = page_pdf(&backend, args, &body);
            assert_eq!(text(&doc, 1), "After", "{backend} {args:?}");
            // The picture is 100 pixels high, and the style sheet puts it 40
            // pixels below the margin of 10 mm.
            let [_, top, _, height] = green_box(&doc, 1);
            let expected = (28.35 + 40.0 * 0.6, 100.0 * 0.6);
            assert!(
                (top - expected.0).abs() < 2.0 && (height - expected.1).abs() < 2.0,
                "{backend} {args:?}: {top} {height}, expected {expected:?}"
            );
        }
        let picture = page_png(&backend, &[], &body);
        assert!(is_near(picture.get_pixel(50, 90), [0, 255, 0]), "{backend}");
        assert!(is_near(picture.get_pixel(50, 20), [255; 3]), "{backend}");
    }
}

#[test]
fn a_local_page_cannot_read_what_a_server_does_not_share() {
    // The server sends no CORS headers.
    let server = serve(vec![
        ("/data.txt", "text/plain", "Secret".into()),
        ("/frame.html", "text/html", "<title>Secret</title>".into()),
    ]);
    let body = format!(
        "<iframe id=frame style='display:none' src='{server}/frame.html'></iframe>\
         <p id=p></p><p id=q></p><script>\
         onload = () => {{\
           try {{ p.textContent = frame.contentDocument.title }}\
           catch {{ p.textContent = 'Denied' }}\
           try {{\
             const request = new XMLHttpRequest();\
             request.open('GET', '{server}/data.txt', false);\
             request.send();\
             q.textContent = request.responseText;\
           }} catch {{ q.textContent = 'Denied' }}\
         }}</script>"
    );
    // The page waits for the request, so no delay is needed, which could be too short.
    for backend in backends() {
        let doc = page_pdf(&backend, &[], &body);
        assert_eq!(text(&doc, 1), "DeniedDenied", "{backend}");
    }
}

#[test]
fn a_page_from_a_server_cannot_read_local_style_sheets() {
    let pages = Pages::new();
    let secret = pages.output("secret.css");
    std::fs::write(&secret, "/* screen */ p::after { content: 'Secret' }").expect("write styles");
    let path = secret.to_string_lossy().replace('\\', "/");
    let url = format!("file:///{}", path.trim_start_matches('/'));
    let styles = serve(vec![(
        "/style.css",
        "text/css",
        format!("@import '{url}'; p::before {{ content: 'Own' }}"),
    )]);
    let body = format!(
        "<!DOCTYPE html><link rel=stylesheet href='{url}'>\
         <link rel=stylesheet href='{styles}/style.css'><p>Hello</p>"
    );
    let page = serve(vec![("/", "text/html", body)]);
    for backend in backends() {
        let args = ["--backend", &backend];
        let doc = pdf(&args, &[Path::new(&page), &pages.output("out.pdf")]);
        assert_eq!(text(&doc, 1), "OwnHello", "{backend}");
    }
}

#[test]
fn print_styles_in_parts_of_a_page_apply_only_when_asked() {
    let part = format!("<style>{MEDIA_STYLES}</style>{MEDIA_BODY}");
    for backend in backends() {
        for body in [
            format!(
                "<div id=host></div><script>\
                 host.attachShadow({{ mode: 'open' }}).innerHTML = '{part}'</script>"
            ),
            format!("<iframe style='height:500px;border:0' srcdoc='{part}'></iframe>"),
        ] {
            let pages = Pages::new();
            assert_media_types(&backend, &[], &pages.add("page.html", &body));
        }
    }
}

#[test]
fn what_may_still_use_its_print_styles_is_reported() {
    let other = serve(vec![("/", "text/html", "<p>Other</p>".into())]);
    let body = format!("<!DOCTYPE html><p>Hello</p><iframe src='{other}/'></iframe>");
    let page = serve(vec![("/", "text/html", body)]);
    for backend in backends() {
        let pages = Pages::new();
        let out = pages.output("out.pdf");
        let run = |args: &[&str]| {
            let args = [&["--backend", &backend], args].concat();
            let files = [Path::new(&page), &out];
            let output = succeed(env!("CARGO_BIN_EXE_wkhtmltopdf"), &args, &files);
            String::from_utf8_lossy(&output.stderr).into_owned()
        };
        let has_setting = backend == "chrome" || cfg!(target_os = "macos") && backend == "webkit";
        let warning = format!("Warning: print styles may apply in {other}/, ");
        assert_eq!(run(&[]).contains(&warning), !has_setting, "{backend}");
        for option in ["--quiet", "--print-media-type"] {
            assert!(!run(&[option]).contains("Warning"), "{backend} {option}");
        }
    }
}

#[test]
fn a_page_is_laid_out_for_the_width_of_the_paper() {
    let body = "<style>p { display: none }\
                @media (max-width: 599px) { #narrow { display: block } }\
                @media (min-width: 600px) and (max-width: 999px) { #a4 { display: block } }\
                @media (min-width: 1000px) { #wide { display: block } }</style>\
                <p id=narrow>Narrow</p><p id=a4>A4</p><p id=wide>Wide</p>";
    // Older versions of Qt take the paper for narrower: issue #116.
    for backend in backends().iter().filter(|name| *name != "qt") {
        assert_eq!(text(&page_pdf(backend, &[], body), 1), "A4");
        let doc = page_pdf(backend, &["--orientation", "Landscape"], body);
        assert_eq!(text(&doc, 1), "Wide");
        let doc = page_pdf(backend, &["--page-size", "A6"], body);
        assert_eq!(text(&doc, 1), "Narrow");
    }
}

#[test]
fn scripts_see_the_width_of_the_paper() {
    let body = "<p id=p></p><script>p.textContent = innerWidth</script>";
    for backend in backends() {
        let width = |args| -> i32 {
            let doc = page_pdf(&backend, args, body);
            text(&doc, 1).parse().expect("a number")
        };
        // 190 and 277 mm, with pixels of 0.6 and 0.75 points.
        assert_eq!(width(&[]), 897, "{backend}");
        let landscape = width(&["--orientation", "Landscape"]);
        assert_eq!(landscape, 1308, "{backend}");
        let constant = width(&["--disable-smart-shrinking"]);
        assert_eq!(constant, 718, "{backend}");
    }
}

// ---------------------------------------------------------------------------
// Headers and footers
// ---------------------------------------------------------------------------

/// Three pages with a title.
const LONG_PAGE: &str = "<title>Tom &amp; Jerry</title><style>p + p { break-before: page }</style>\
                         <p>First</p><p>Second</p><p>Third</p>";

#[test]
fn headers_and_footers_know_their_page() {
    for backend in backends() {
        let pages = Pages::new();
        let long = pages.add("long.html", LONG_PAGE);
        let short = pages.add("short.html", "<title>Short</title><p>Last</p>");
        let doc = pdf(
            &[
                "--backend",
                &backend,
                "--header-left",
                "[page]/[toPage]",
                "--header-center",
                "[title]",
                "--header-right",
                "([sitepage]/[sitepages])",
                "--header-line",
                "--footer-left",
                "[doctitle]",
                "--footer-center",
                "[who] <b>",
                "--footer-right",
                "[unknown]",
                "--replace",
                "who",
                "me",
                "--page-offset",
                "10",
            ],
            &[&long, &short, &pages.output("out.pdf")],
        );
        let expected = [
            ("First", "11/14Tom&Jerry(1/3)"),
            ("Second", "12/14Tom&Jerry(2/3)"),
            ("Third", "13/14Tom&Jerry(3/3)"),
            ("Last", "14/14Short(1/1)"),
        ];
        assert_eq!(doc.get_pages().len(), expected.len(), "{backend}");
        assert_page_size(&doc, A4);
        for (page, (body, header)) in (1..).zip(expected) {
            assert_eq!(text(&doc, page), body, "{backend}");
            let footer = "Tom&Jerryme<b>[unknown]";
            assert_eq!(
                bands(&doc, page),
                [format!("{header}{footer}")],
                "{backend}"
            );
        }
    }
}

#[test]
fn covers_and_pages_have_options_of_their_own() {
    // As in the original, a cover counts and only has no header itself.
    for backend in backends() {
        let pages = Pages::new();
        let square = "<div style='width:100px;height:100px;background:#0a0'></div>";
        let add = |name: &str| pages.add(&format!("{name}.html"), &format!("{name}{square}"));
        let (cover, first, second) = (add("Cover"), add("First"), add("Second"));
        let out = pages.output("out.pdf");
        let path = |path: &Path| path.to_str().expect("UTF-8").to_owned();
        let args = [
            "--backend",
            &backend,
            "--header-left",
            "[page]/[toPage]",
            "--footer-html",
            &path(&pages.add("footer.html", "Footer")),
            "--margin-bottom",
            "20mm",
            "cover",
            &path(&cover),
            "--zoom",
            "2",
            &path(&first),
            "--header-left",
            "- [page] -",
            "page",
            &path(&second),
            "--zoom",
            "3",
        ];
        let doc = pdf(&args, &[&out]);
        assert_eq!(doc.get_pages().len(), 3, "{backend}");
        for (page, (body, header, zoom)) in (1..).zip([
            ("Cover", None, 2.0),
            ("First", Some("-2-"), 1.0),
            ("Second", Some("3/3"), 3.0),
        ]) {
            assert_eq!(text(&doc, page), body, "{backend}");
            let expected = header.map(|header| vec![header, "Footer"]);
            assert_eq!(bands(&doc, page), expected.unwrap_or_default(), "{backend}");
            let [_, _, width, _] = green_box(&doc, page);
            assert!((width - 60.0 * zoom).abs() < 1.0, "{backend}: {width}");
        }
    }
}

#[test]
fn a_toc_is_where_it_is_asked_for() {
    // printpdf is in every build.
    let pages = Pages::new();
    let mut files = Vec::new();
    for name in ["Cover", "First", "Second"] {
        let page = pages.output(&format!("{name}.html"));
        let html = format!("<html><body><h1>{name}</h1></body></html>");
        std::fs::write(&page, html).expect("write page");
        files.push(page);
    }
    let [cover, first, second] = &files[..] else {
        unreachable!()
    };
    let files: [&Path; 8] = [
        Path::new("cover"),
        cover,
        first,
        Path::new("toc"),
        Path::new("--toc-header-text"),
        Path::new("Contents"),
        second,
        &pages.output("out.pdf"),
    ];
    let binary = env!("CARGO_BIN_EXE_wkhtmltopdf");
    let output = succeed(binary, &["--backend", "printpdf"], &files);
    let messages = String::from_utf8_lossy(&output.stderr);
    assert!(messages.contains("no page numbers"), "{messages}");
    let doc = Document::load(files[7]).expect("a PDF");
    let words: Vec<String> = doc.get_pages().keys().map(|p| text(&doc, *p)).collect();
    assert_eq!(words[..2], ["Cover", "First"]);
    assert_eq!(words[3], "Second");
    for (word, is_there) in [
        ("Contents", true),
        ("First", true),
        ("Second", true),
        ("Cover", false),
    ] {
        assert_eq!(words[2].contains(word), is_there, "{word}: {}", words[2]);
    }
}

#[test]
fn the_default_header_is_that_of_the_original() {
    for backend in backends() {
        let print = |args: &[&str]| {
            let doc = page_pdf(&backend, args, "<div style='height:50px;background:#0a0'>");
            let [header] = &bands(&doc, 1)[..] else {
                panic!("{backend} {args:?}: no header");
            };
            (header.clone(), green_box(&doc, 1)[1])
        };
        let (header, top) = print(&["--default-header"]);
        assert!(header.ends_with("page.html1/1"), "{backend}: {header}");
        // 2 cm
        assert!((top - 56.7).abs() < 1.5, "{backend}: {top}");

        let (header, top) = print(&["--default-header", "--header-left", "A", "-T", "3cm"]);
        assert_eq!(header, "A1/1", "{backend}");
        assert!((top - 85.0).abs() < 1.5, "{backend}: {top}");
    }
}

/// A word for the command lines on stdin.
fn quoted(path: &Path) -> String {
    let path = path.to_str().expect("UTF-8");
    format!("'{}'", path.replace('\\', "\\\\"))
}

#[test]
fn command_lines_are_read_from_stdin() {
    for backend in backends() {
        let pages = Pages::new();
        let first = pages.add("first.html", "First");
        let second = pages.add("second.html", "Second");
        let missing = pages.output("missing.html");
        let outputs = ["1.pdf", "two words.pdf", "3.pdf", "4.pdf"].map(|name| pages.output(name));
        let lines = [
            format!("{} {}\n", quoted(&first), quoted(&outputs[0])),
            format!(
                "-O Landscape --header-left \"a 'b'\" {} {} {}\r\n",
                quoted(&first),
                quoted(&second),
                quoted(&outputs[1])
            ),
            format!("{} {}\n", quoted(&missing), quoted(&outputs[2])),
            format!("{} {}\n", quoted(&first), quoted(&outputs[3])),
        ];
        let binary = env!("CARGO_BIN_EXE_wkhtmltopdf");
        let args = ["--backend", &backend, "-s", "A5", "--read-args-from-stdin"];

        let (output, _) = pipe(binary, &args, &lines.concat());
        // The third page is not there, and as in the original that is the end.
        assert_eq!(output.status.code(), Some(1), "{backend}: {output:?}");
        assert!(!outputs[2].exists() && !outputs[3].exists(), "{backend}");

        // The arguments of the program count for each, and those of a line for
        // that one only.
        assert!(outputs[0].exists(), "{backend}: {output:?}");
        let doc = Document::load(&outputs[0]).expect("a PDF");
        assert_page_size(&doc, (419.5, 595.3));
        assert_eq!(text(&doc, 1), "First", "{backend}");
        assert!(bands(&doc, 1).is_empty(), "{backend}");
        let doc = Document::load(&outputs[1]).expect("a PDF");
        assert_page_size(&doc, (595.3, 419.5));
        assert!(text(&doc, 2).contains("Second"), "{backend}");
        assert_eq!(bands(&doc, 2), ["a'b'"], "{backend}");

        let (output, _) = pipe(binary, &args, "");
        assert!(output.status.success(), "{backend}: {output:?}");
    }
}

#[test]
fn html_headers_and_footers_get_the_names_in_their_url() {
    const SCRIPT: &str = "<p id=p></p><script>\
                          const [, page] = /[?&]page=([^&]*)/.exec(location.search);\
                          const [, title] = /[?&]title=([^&]*)/.exec(location.search);\
                          p.textContent = page + ':' + decodeURI(title)</script>";
    for backend in backends() {
        let pages = Pages::new();
        let page = pages.add("page.html", LONG_PAGE);
        let header = pages.add("header.html", &format!("H{SCRIPT}"));
        let footer = pages.add("footer.html", "<a href='http://example.com/a'>F</a>");
        let doc = pdf(
            &[
                "--backend",
                &backend,
                "--header-html",
                header.to_str().expect("UTF-8"),
                "--footer-html",
                footer.to_str().expect("UTF-8"),
                "--footer-left",
                "[page]",
            ],
            &[&page, &pages.output("out.pdf")],
        );
        assert_eq!(doc.get_pages().len(), 3, "{backend}");
        for (page, body) in (1..).zip(["First", "Second", "Third"]) {
            assert_eq!(text(&doc, page), body, "{backend}");
            // decodeURI leaves what means something in a URL.
            let header = format!("H{page}:Tom%26Jerry");
            let expected = [page.to_string(), header, "F".into()];
            assert_eq!(bands(&doc, page), expected, "{backend}");

            // WebKitGTK writes no links at all.
            if backend != "webkit" || cfg!(target_os = "macos") {
                let links = doc.get_page_annotations(doc.get_pages()[&page]);
                assert_eq!(links.expect("links").len(), 1, "{backend}");
            }
        }
    }
}

#[test]
fn html_headers_and_footers_wait_for_their_scripts_at_the_same_time() {
    const PAGES: u32 = 12;
    const DELAY: Duration = Duration::from_secs(3);
    // Every one of them has to get its time, whichever is printed first.
    let script = |name: &str| {
        format!(
            "<p id=p></p><script>\
             const [, page] = /[?&]page=([^&]*)/.exec(location.search);\
             let frames = 0;\
             const count = () => {{ frames += 1; requestAnimationFrame(count) }};\
             count();\
             const isShown = () => frames > 1 && !document.hidden;\
             setTimeout(() => p.textContent = '{name}' + page + (isShown() ? 'ok' : 'hidden'),\
                        2500)</script>"
        )
    };
    for backend in backends() {
        let pages = Pages::new();
        let style = "<style>p { break-after: page } p:last-child { break-after: auto }</style>";
        let body: String = (1..=PAGES).map(|page| format!("<p>P{page}</p>")).collect();
        let page = pages.add("page.html", &(style.to_owned() + &body));
        // Another input with other settings, whose headers are not printed with the rest.
        let last = pages.add("last.html", "<p>Last</p>");
        let header = pages.add("header.html", &script("H"));
        let footer = pages.add("footer.html", &script("F"));
        let out = pages.output("out.pdf");
        let path = |path: &Path| path.to_str().expect("UTF-8").to_owned();
        let (page, last, out) = (path(&page), path(&last), path(&out));
        let (header, footer) = (path(&header), path(&footer));
        let delay = DELAY.as_millis().to_string();
        let args = [
            "--backend",
            &backend,
            "--margin-top",
            "20mm",
            "--margin-bottom",
            "20mm",
            &page,
            "--header-html",
            &header,
            "--footer-html",
            &footer,
            "--javascript-delay",
            &delay,
            &last,
            "--header-html",
            &header,
            "--javascript-delay",
            &delay,
            "--zoom",
            "1.5",
            &out,
        ];
        let start = Instant::now();
        succeed(env!("CARGO_BIN_EXE_wkhtmltopdf"), &args, &[]);
        let time = start.elapsed();

        let doc = Document::load(&out).expect("a PDF");
        assert_eq!(doc.get_pages().len(), PAGES as usize + 1, "{backend}");
        for page in 1..=PAGES {
            assert_eq!(text(&doc, page), format!("P{page}"), "{backend}");
            let expected = ["H", "F"].map(|name| format!("{name}{page}ok"));
            assert_eq!(bands(&doc, page), expected, "{backend}");
        }
        let expected = [format!("H{}ok", PAGES + 1)];
        assert_eq!(bands(&doc, PAGES + 1), expected, "{backend}");

        // Less than one after the other would take.
        let one_by_one = DELAY * (2 * PAGES + 1);
        assert!(time < one_by_one, "{backend}: it took {time:?}");
    }
}

/// Convert a page with a green header or footer of 100 pixels.
fn green_band(backend: &str, args: &[&str]) -> Document {
    println!("{backend} {args:?}");
    let pages = Pages::new();
    let page = pages.add(
        "page.html",
        "<div style='height:50px;background:#00f'></div>",
    );
    pages.add(
        "band.html",
        "<div style='height:100px;background:#0a0'></div>",
    );
    let output = Command::new(env!("CARGO_BIN_EXE_wkhtmltopdf"))
        .current_dir(pages.0.path())
        .args(["--backend", backend])
        .args(args)
        .args([page, pages.output("out.pdf")])
        .output()
        .expect("run the binary");
    assert!(output.status.success(), "{output:?}");
    Document::load(pages.output("out.pdf")).expect("a PDF")
}

#[test]
fn html_headers_and_footers_are_where_the_original_has_them() {
    let is_blue = |[r, g, b]: [f32; 3]| b > 0.9 && r.max(g) < 0.1;
    let is_white = |[r, g, b]: [f32; 3]| r.min(g).min(b) > 0.99;
    let header = ["--header-html", "band.html"];
    let footer = ["--footer-html", "band.html"];
    // Measured with wkhtmltopdf 0.12.6.1: the top of the header or footer and
    // that of the page.
    let cases: &[(&[&[&str]], f32, f32)] = &[
        (&[&header], 20.0, 80.0),
        (&[&header, &["-T", "40mm"]], 53.4, 113.4),
        (
            &[&header, &["-T", "40mm", "--header-spacing", "5"]],
            39.2,
            113.4,
        ),
        (&[&header, &["--zoom", "2"]], 40.0, 160.0),
        (&[&footer, &["-T", "10mm"]], 762.0, 28.3),
        (
            &[
                &footer,
                &["-T", "10mm", "-B", "50mm", "--footer-spacing", "5"],
            ],
            714.5,
            28.3,
        ),
    ];
    for backend in backends() {
        for (args, band_top, page_top) in cases {
            let doc = green_band(&backend, &args.concat());
            let [left, top, width, _] = green_box(&doc, 1);
            assert!((top - band_top).abs() < 2.0, "{backend} {args:?}: {top}");
            assert!((left - 28.3).abs() < 1.0, "{backend} {args:?}: {left}");
            assert!((width - 538.5).abs() < 2.0, "{backend} {args:?}: {width}");

            let page = filled_box(&doc, 1, is_blue).expect("the page");
            assert!((page[1] - page_top).abs() < 2.0, "{backend}: {page:?}");
            // It would hide the page.
            assert_eq!(filled_box(&doc, 1, is_white), None, "{backend}");
        }
    }
}

#[test]
fn a_text_header_does_not_hide_the_page() {
    let is_white = |[r, g, b]: [f32; 3]| r.min(g).min(b) > 0.99;
    for backend in backends() {
        let body = "<div style='height:100px;background:#0a0'></div>";
        let doc = page_pdf(&backend, &["--header-left", "H", "--footer-line"], body);
        assert_eq!(bands(&doc, 1), ["H"], "{backend}");
        assert!((green_box(&doc, 1)[1] - 28.3).abs() < 2.0, "{backend}");
        assert_eq!(filled_box(&doc, 1, is_white), None, "{backend}");
    }
}

#[test]
fn headers_that_cannot_be_printed_are_errors() {
    for backend in backends() {
        let pages = Pages::new();
        let page = pages.add("page.html", "Page");
        for (header, message) in [("<b>Header</b>", "--header-html"), ("missing.html", "")] {
            let output = run(
                env!("CARGO_BIN_EXE_wkhtmltopdf"),
                &["--backend", &backend, "--header-html", header],
                &[&page, &pages.output("out.pdf")],
            );
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(1), "{backend}: {stderr}");
            assert!(stderr.contains(message), "{backend}: {stderr}");
            assert!(!pages.output("out.pdf").exists(), "{backend}");
        }
    }
}

// ---------------------------------------------------------------------------
// Headings
// ---------------------------------------------------------------------------

/// The entries of the outline in a PDF: how deep, what, and on which page.
fn outline(doc: &Document) -> Vec<(usize, String, u32)> {
    fn add(
        doc: &Document,
        parent: &Dictionary,
        depth: usize,
        entries: &mut Vec<(usize, String, u32)>,
    ) {
        let mut next = parent.get(b"First").ok();
        while let Some(item) = next {
            let item = doc.dereference(item).expect("an item").1;
            let item = item.as_dict().expect("a dictionary");
            let title = item.get(b"Title").and_then(lopdf::decode_text_string);
            let place = item.get(b"Dest").and_then(Object::as_array).expect("Dest");
            let page = place[0].as_reference().expect("a page");
            let pages = doc.get_pages();
            let page = pages.iter().find(|(_, id)| **id == page);
            let page = page.expect("a page of the document").0;
            entries.push((depth, title.expect("Title"), *page));
            add(doc, item, depth + 1, entries);
            next = item.get(b"Next").ok();
        }
    }
    let mut entries = Vec::new();
    if let Ok(outlines) = doc.catalog().expect("catalog").get(b"Outlines") {
        let outlines = doc.dereference(outlines).expect("the outline").1;
        add(doc, outlines.as_dict().expect("it"), 0, &mut entries);
    }
    entries
}

/// Pages that also printpdf can read.
fn add_pages_with_headings(pages: &Pages) -> [PathBuf; 2] {
    let add = |name: &str, body: &str| {
        let path = pages.output(name);
        let head = format!("<meta charset=\"utf-8\"/><title>{name}</title>");
        let html = format!("<html><head>{head}</head><body>{body}</body></html>");
        std::fs::write(&path, html).expect("write page");
        path
    };
    let next_page = "style=\"break-before:page\"";
    [
        add(
            "a.html",
            &format!(
                "<p>Two</p><h1>One <b>&amp; é</b></h1><h2>First</h2><h4>Deep</h4>\
                 <h1 {next_page}>Two</h1><p>Text</p><h2>Second</h2>"
            ),
        ),
        add("b.html", "<h1>Three</h1>"),
    ]
}

#[test]
fn the_outline_has_the_headings() {
    let mut backends = backends();
    backends.push("printpdf".into());
    for backend in backends {
        let pages = Pages::new();
        let [first, second] = add_pages_with_headings(&pages);
        let out = pages.output("out.pdf");
        let convert = |args: &[&str]| {
            let args = [&["--backend", &backend], args].concat();
            outline(&pdf(&args, &[&first, &second, &out]))
        };
        let entry = |(depth, title, page): (usize, &str, u32)| (depth, title.to_owned(), page);
        let all = [
            (0, "One & é", 1),
            (1, "First", 1),
            (2, "Deep", 1),
            (0, "Two", 2),
            (1, "Second", 2),
            (0, "Three", 3),
        ]
        .map(entry);
        assert_eq!(convert(&[]), all, "{backend}");
        let doc = Document::load(&out).expect("a PDF");
        let mode = doc.catalog().and_then(|catalog| catalog.get(b"PageMode"));
        assert_eq!(
            mode.and_then(Object::as_name).ok(),
            Some(&b"UseOutlines"[..])
        );

        let top: Vec<_> = all
            .iter()
            .filter(|(depth, ..)| *depth == 0)
            .cloned()
            .collect();
        assert_eq!(convert(&["--outline-depth", "1"]), top, "{backend}");
        assert_eq!(convert(&["--no-outline"]), [], "{backend}");

        let second = second.to_str().expect("UTF-8");
        let args = ["--backend", &backend, "cover", second];
        let after_cover = all[..5].iter().cloned();
        let after_cover: Vec<_> = after_cover.map(|(d, t, page)| (d, t, page + 1)).collect();
        assert_eq!(
            outline(&pdf(&args, &[&first, &out])),
            after_cover,
            "{backend}"
        );
    }
}

#[test]
fn the_dump_of_the_outline_is_that_of_the_original() {
    let mut backends = backends();
    backends.push("printpdf".into());
    for backend in backends {
        let pages = Pages::new();
        let [first, second] = add_pages_with_headings(&pages);
        let dump = pages.output("outline.xml");
        let args = [
            "--backend",
            &backend,
            // It is about the one in the PDF.
            "--no-outline",
            "--dump-outline",
            dump.to_str().expect("UTF-8"),
        ];
        pdf(&args, &[&first, &second, &pages.output("out.pdf")]);
        assert_eq!(
            std::fs::read_to_string(&dump).expect("the dump"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<outline xmlns="http://wkhtmltopdf.org/outline">
  <item title="a.html" page="0" link="__WKANCHOR_0" backLink="__WKANCHOR_1">
    <item title="One &amp; é" page="1" link="__WKANCHOR_2" backLink="__WKANCHOR_3">
      <item title="First" page="1" link="__WKANCHOR_4" backLink="__WKANCHOR_5">
        <item title="Deep" page="1" link="__WKANCHOR_6" backLink="__WKANCHOR_7"/>
      </item>
    </item>
    <item title="Two" page="2" link="__WKANCHOR_8" backLink="__WKANCHOR_9">
      <item title="Second" page="2" link="__WKANCHOR_a" backLink="__WKANCHOR_b"/>
    </item>
  </item>
  <item title="b.html" page="2" link="__WKANCHOR_c" backLink="__WKANCHOR_d">
    <item title="Three" page="3" link="__WKANCHOR_e" backLink="__WKANCHOR_f"/>
  </item>
</outline>
"#,
            "{backend}"
        );
    }
}

#[test]
fn visible_headings_are_found_whatever_their_style() {
    // Its policy forbids scripts and styles that are not its own.
    let body = "<meta http-equiv=Content-Security-Policy \
                content=\"default-src 'none'; style-src 'unsafe-inline'\">\
                <style>h1 a { border: 9px solid red } h1 > :first-child { color: #0a0 }</style>\
                <h1 style='opacity: .5'><b>Pale</b></h1>\
                <div style='mix-blend-mode: multiply'><h1>Blended</h1></div>\
                <h1 style='transform: rotate(3deg)'>Turned</h1>\
                <h1 style='display: flex'><a href='http://example.com/'>Link</a></h1>\
                <h1 style='display: none'>None</h1>\
                <h1 style='visibility: hidden'>Hidden</h1><h1> </h1>\
                <h1 id=host>Host</h1>";
    for backend in backends() {
        let doc = page_pdf(&backend, &[], body);
        let titles: Vec<String> = outline(&doc).into_iter().map(|entry| entry.1).collect();
        let expected = ["Pale", "Blended", "Turned", "Link", "Host"];
        assert_eq!(titles, expected, "{backend}");
        // Nothing is left of how they were found.
        let page = doc.get_dictionary(doc.get_pages()[&1]).expect("page");
        let links = page.get(b"Annots").map(|links| doc.dereference(links));
        let links = links.map_or(0, |links| {
            links.expect("links").1.as_array().expect("a list").len()
        });
        assert!(links <= 1, "{backend}: {links} links");
        assert!(!format!("{:?}", doc.objects).contains("wkhtmltopdf-heading"));
    }
}

/// The smallest area that has all parts of a link, as [`green_box`] gives it, and
/// where the link leads: a URL, or a page and the points from its top.
type Link = ([f32; 4], Result<String, (u32, f32)>);

/// The links on a page.
fn links(doc: &Document, page: u32) -> Vec<Link> {
    let get = |dict: &Dictionary, key: &[u8]| -> Option<Object> {
        Some(doc.dereference(dict.get(key).ok()?).ok()?.1.clone())
    };
    let ids = doc.get_pages();
    let height = page_size(doc, page).1;
    let page = doc.get_dictionary(ids[&page]).expect("page");
    let annotations = get(page, b"Annots").unwrap_or(Object::Array(Vec::new()));
    let mut found: Vec<Link> = Vec::new();
    for link in annotations.as_array().expect("a list") {
        let link = doc.dereference(link).expect("a link").1;
        let link = link.as_dict().expect("a dictionary");
        let action = get(link, b"A").and_then(|action| action.as_dict().ok().cloned());
        let url = action.as_ref().and_then(|action| get(action, b"URI"));
        let target = if let Some(url) = url {
            let url = url.as_str().expect("a string");
            Ok(String::from_utf8_lossy(url).into_owned())
        } else {
            let place = get(link, b"Dest").or_else(|| get(action.as_ref()?, b"D"));
            let mut place = place.expect("a destination");
            if let Object::Name(name) | Object::String(name, _) = &place {
                let names = get(doc.catalog().expect("catalog"), b"Dests").expect("names");
                place = get(names.as_dict().expect("names"), name).expect("the name");
            }
            let place = place.as_array().expect("a place");
            let page = place[0].as_reference().expect("a page");
            let (number, _) = ids.iter().find(|(_, id)| **id == page).expect("a page");
            Err((*number, height - place[3].as_float().expect("a height")))
        };
        let sides = get(link, b"Rect").expect("Rect");
        let sides = sides.as_array().expect("four numbers").iter();
        let sides: Vec<f32> = sides.map(|side| side.as_float().expect("one")).collect();
        let (left, right) = (sides[0].min(sides[2]), sides[0].max(sides[2]));
        let (top, bottom) = (sides[1].max(sides[3]), sides[1].min(sides[3]));
        let area = [left, height - top, right - left, top - bottom];
        match found.iter_mut().find(|(_, other)| *other == target) {
            Some((known, _)) => {
                let [x, y, width, height] = *known;
                let (right, bottom) = (x + width, y + height);
                let (left, top) = (x.min(area[0]), y.min(area[1]));
                let (right, bottom) = (right.max(area[0] + area[2]), bottom.max(area[1] + area[3]));
                *known = [left, top, right - left, bottom - top];
            }
            None => found.push((area, target)),
        }
    }
    found
}

#[track_caller]
fn assert_near(actual: [f32; 4], expected: [f32; 4]) {
    let differs = |(a, b): (f32, f32)| (a - b).abs() > 2.0;
    assert!(
        !actual.into_iter().zip(expected).any(differs),
        "{actual:?} is not {expected:?}"
    );
}

#[test]
fn links_are_in_the_pdf() {
    let next = "<div style='break-before: page'></div>";
    let space = "<div style='height: 100px'></div>";
    let text = "a link that goes on in the next line";
    let body = format!(
        "<style>a {{ transition: all 1s }} .green {{ background: #0a0; color: #000 }}</style>\
         <div style='width: 150px; margin-left: 200px'>\
         Text <a href='http://example.com/a?b=(c)'><span class=green>{text}</span></a></div>\
         <p><a href='#id'>To the third page</a>\
         {next}<a href='http://example.com/picture'>\
         <img class=green width=100 height=60 src=\"data:image/svg+xml,\
         <svg xmlns='http://www.w3.org/2000/svg'/>\"></a>\
         <p><a href='#name'>To the last page</a>\
         {next}{space}<p>Text<table><tr id=id><td>Row</table>\
         {next}{space}<p>Text<p>Text <a name=name></a>"
    );
    // Without layers WebKit writes links on macOS, and with them it does not.
    for style in ["", "mix-blend-mode: multiply"] {
        let body = format!("{body}<p style='{style}'>Text");
        for backend in backends() {
            let doc = page_pdf(&backend, &[], &body);
            assert_eq!(doc.get_pages().len(), 4, "{backend}");
            let [(place, url), (_, inner)] = &links(&doc, 1)[..] else {
                panic!("{backend} {style}: {:?}", links(&doc, 1));
            };
            assert_eq!(url.as_deref(), Ok("http://example.com/a?b=(c)"));
            assert_near(*place, green_box(&doc, 1));
            let (page, top) = inner.clone().expect_err("a place in the document");
            assert_eq!(page, 3, "{backend} {style}");
            // Below the margin of 28 points, the space of 60 and a paragraph.
            assert!((90.0..140.0).contains(&top), "{backend} {style}: {top}");

            let [(place, url), (_, inner)] = &links(&doc, 2)[..] else {
                panic!("{backend} {style}: {:?}", links(&doc, 2));
            };
            assert_eq!(url.as_deref(), Ok("http://example.com/picture"));
            let picture = green_box(&doc, 2);
            assert_near([place[0], place[1], place[2], picture[3]], picture);
            // The link is also as high as its text, which may be lower.
            assert!((0.0..9.0).contains(&(place[3] - picture[3])), "{backend}");
            let (page, top) = inner.clone().expect_err("a place in the document");
            assert_eq!(page, 4, "{backend} {style}");
            assert!((90.0..140.0).contains(&top), "{backend} {style}: {top}");
        }
    }
}

#[test]
fn links_within_a_page_lead_to_the_height_of_their_target() {
    let space = |height: u32| format!("<div style='height: {height}px'></div>");
    let green = |id: &str| format!("<div id='{id}' style='background: #0a0'>Target</div>");
    // The second link says the name of the file, as links to other inputs do.
    let body = |wide: &str| {
        format!(
            "<p><a href='#far'>far</a><p><a href='page.html#é'>next</a><p><a href='#'>start</a>{}{}\
             {wide}<div style='break-before: page'></div>{}{}",
            space(700),
            green("far"),
            space(400),
            green("é"),
        )
    };
    let wide = "<div style='width: 1500px'>Wide</div>";
    let cases: [(&[&str], &str); 5] = [
        (&[], ""),
        (&[], wide),
        (&["--no-outline", "--zoom", "0.8"], ""),
        (&["--disable-smart-shrinking"], ""),
        (&["--margin-top", "40mm", "--page-size", "A3"], ""),
    ];
    for backend in backends() {
        for (args, wide) in cases {
            let doc = page_pdf(&backend, args, &body(wide));
            assert_eq!(doc.get_pages().len(), 2, "{backend} {args:?}");
            let [(_, far), (_, next), (_, start)] = &links(&doc, 1)[..] else {
                panic!("{backend} {args:?}: {:?}", links(&doc, 1));
            };
            for (target, expected) in [(far, 1), (next, 2)] {
                let (page, top) = target.clone().expect_err("a place in the document");
                let [_, green, ..] = green_box(&doc, expected);
                assert_eq!(page, expected, "{backend} {args:?}");
                assert!(
                    (top - green).abs() < 3.0,
                    "{backend} {args:?}: {top} is not {green}"
                );
            }
            let (page, top) = start.clone().expect_err("a place in the document");
            assert!(page == 1 && top.abs() < 1.0, "{backend} {args:?}: {top}");
            // Nothing is left of how they were found.
            assert!(!format!("{:?}", doc.objects).contains("wkhtmltopdf-"));
        }
    }
}

#[test]
fn links_with_a_background_are_in_the_pdf() {
    let body = |link: &str, layer: &str| {
        format!(
            "<div style='width: 150px; margin-left: 200px'>Text <a href='http://example.com/' \
             style='background: #0a0; color: #000; padding: 0 3px; {link}'>\
             a link that goes on in the next line</a></div><p style='{layer}'>Text"
        )
    };
    for backend in backends() {
        // Chromium cuts round corners out of something larger, which `green_box`
        // does not know.  They are in the same place.
        let green = green_box(&page_pdf(&backend, &[], &body("", "")), 1);
        for link in ["", "border-radius: 5px"] {
            for layer in ["", "mix-blend-mode: multiply"] {
                let doc = page_pdf(&backend, &[], &body(link, layer));
                let [(place, url)] = &links(&doc, 1)[..] else {
                    panic!("{backend} {link} {layer}: {:?}", links(&doc, 1));
                };
                assert_eq!(url.as_deref(), Ok("http://example.com/"));
                assert_near(*place, green);
            }
        }
    }
}

#[test]
fn links_in_html_footers_are_in_the_pdf() {
    for backend in backends() {
        let pages = Pages::new();
        let page = pages.add("page.html", "Text");
        let footer = "<a style='background: #0a0' href='http://example.com/'>Us</a>";
        let footer = pages.add("footer.html", footer);
        let footer = footer.to_str().expect("UTF-8");
        let args = ["--backend", &backend, "--footer-html", footer];
        let doc = pdf(&args, &[&page, &pages.output("out.pdf")]);
        let [(place, url)] = &links(&doc, 1)[..] else {
            panic!("{backend}: {:?}", links(&doc, 1));
        };
        assert_eq!(url.as_deref(), Ok("http://example.com/"));
        assert_near(*place, green_box(&doc, 1));
    }
}

/// Two inputs of two pages each that link to each other: the second page of each
/// has something with a name below a space of 100 pixels.
fn add_pages_with_links(pages: &Pages) {
    let second_page = "<div style='break-before: page'></div><div style='height: 100px'></div>";
    let first = format!(
        "<p><a href=b.html>all</a><p><a href='b.html#k'>k</a><p><a href='./b.html#caf%C3%A9'>é</a>\
         <p><a href='b.html#none'>none</a><p><a href='http://example.com/'>out</a>\
         <p><a href='#own'>own</a>{second_page}<p>Text<p id=own>Own"
    );
    pages.add("a.html", &first);
    // Nobody knows where the second link leads before its script has run.
    let second = format!(
        "<p><a href='a.html#own'>back</a><p><a id=late>late</a>{second_page}\
         <p id=k>k<div style='height: 100px'></div><p>Text <a name='café'></a>\
         <script>late.href = ['a.html', 'late'].join('#')</script>"
    );
    pages.add("b.html", &second);
    let path = pages.output("a.html");
    let html = std::fs::read_to_string(&path).expect("the page");
    std::fs::write(&path, html + "<p id=late>Late").expect("write it again");
}

/// Where the links on a page lead, each with the points from the top of a page in
/// steps of 50.
fn targets(doc: &Document, page: u32) -> Vec<Result<String, (u32, u32)>> {
    let links = links(doc, page).into_iter();
    links
        .map(|(_, target)| target.map_err(|(page, top)| (page, (top / 50.0).round() as u32)))
        .collect()
}

#[test]
fn links_lead_to_the_other_inputs() {
    for backend in backends() {
        let pages = Pages::new();
        add_pages_with_links(&pages);
        let doc = pdf_in(&pages, &backend, &["a.html", "b.html"]);
        assert_eq!(doc.get_pages().len(), 4, "{backend}");
        // The margin has 28 points, and each space 60.
        let out = || Ok("http://example.com/".to_owned());
        let expected = [Err((3, 0)), Err((4, 2)), Err((4, 4)), out(), Err((2, 2))];
        assert_eq!(targets(&doc, 1), expected, "{backend}");
        let [Err((2, own)), Err((2, late))] = links(&doc, 3)
            .into_iter()
            .map(|(_, target)| target)
            .collect::<Vec<_>>()[..]
        else {
            panic!("{backend}: {:?}", links(&doc, 3));
        };
        assert!((105.0..135.0).contains(&own), "{backend}: {own}");
        assert!((own + 10.0..own + 40.0).contains(&late), "{backend}");

        // The pages are where the cover puts them, and a page that is not among the
        // inputs has its URL.
        let doc = pdf_in(&pages, &backend, &["cover", "b.html", "toc", "a.html"]);
        let expected = [Err((1, 0)), Err((2, 2)), Err((2, 4)), out(), Err((5, 2))];
        assert_eq!(targets(&doc, 4), expected, "{backend}");
        let doc = pdf_in(&pages, &backend, &["b.html"]);
        let [Ok(own), Ok(late)] = &targets(&doc, 1)[..] else {
            panic!("{backend}: {:?}", targets(&doc, 1));
        };
        assert!(own.starts_with("file:///") && own.ends_with("/a.html#own"));
        assert!(late.ends_with("/a.html#late"), "{backend}: {late}");
    }
}

#[test]
fn links_lead_to_any_kind_of_element() {
    // Each one is at the top of a block of 100 pixels, or 60 points.
    let names = ["picture", "row", "middle", "drawing", "field", "link"];
    let links_to: String = names
        .iter()
        .map(|name| format!("<a href='b.html#{name}'>{name}</a> "))
        .collect();
    let blocks = "<style>body > :not(style) { display: block; height: 100px; margin: 0 }</style>\
        <div><img id=picture width=50 height=50 alt='' src=\"data:image/svg+xml,\
        <svg xmlns='http://www.w3.org/2000/svg'/>\"></div>\
        <table cellspacing=0 cellpadding=0><tr id=row height=100><td>Row</table>\
        <section id=middle style='display: flex; align-items: center'>Middle</section>\
        <svg><rect id=drawing y=50 width=50 height=50 /></svg>\
        <div><textarea name=field style='vertical-align: top'></textarea></div>\
        <p>Text <a id=link href='http://example.com/'>link</a></p>";
    for backend in backends() {
        let pages = Pages::new();
        pages.add("a.html", &links_to);
        pages.add("b.html", blocks);
        let doc = pdf_in(&pages, &backend, &["a.html", "b.html"]);
        let found = links(&doc, 1);
        assert_eq!(found.len(), names.len(), "{backend}: {found:?}");
        for (index, ((_, target), name)) in found.iter().zip(names).enumerate() {
            let (page, top) = target.clone().expect_err("a place in the document");
            let expected = 28.3 + 60.0 * index as f32;
            assert_eq!(page, 2, "{backend} {name}");
            assert!((top - expected).abs() < 5.0, "{backend} {name}: {top}");
        }
        // The one that is a target as well.
        let [(area, _)] = links(&doc, 2)[..] else {
            panic!("{backend}: {:?}", links(&doc, 2));
        };
        assert!(area[2] < 30.0, "{backend}: {area:?}");
    }
}

#[test]
fn links_in_html_footers_lead_to_the_inputs() {
    for backend in backends() {
        let pages = Pages::new();
        add_pages_with_links(&pages);
        let footer = "<a href=b.html>b</a> <a href='b.html#k'>k</a> <a href=c.html>c</a>";
        pages.add("footer.html", footer);
        // These options are not for headers and footers, as in the original.
        let args = [
            "--footer-html",
            "footer.html",
            "--disable-internal-links",
            "--disable-external-links",
            "a.html",
            "b.html",
        ];
        let doc = pdf_in(&pages, &backend, &args);
        for page in 1..=4 {
            let [Err((3, 0)), Err((4, 2)), Ok(url)] = &targets(&doc, page)[..] else {
                panic!("{backend}: {:?}", targets(&doc, page));
            };
            assert!(url.ends_with("/c.html"), "{backend}: {url}");
        }
    }
}

#[test]
fn links_can_be_disabled() {
    for backend in backends() {
        let pages = Pages::new();
        add_pages_with_links(&pages);
        let out = || Ok("http://example.com/".to_owned());
        let convert = |args: &[&str]| pdf_in(&pages, &backend, args);

        // For the input before them only.
        let doc = convert(&["a.html", "--disable-internal-links", "b.html"]);
        assert_eq!(targets(&doc, 1), [out()], "{backend}");
        assert_eq!(targets(&doc, 3).len(), 2, "{backend}");
        let doc = convert(&["a.html", "--disable-external-links", "b.html"]);
        let expected = [Err((3, 0)), Err((4, 2)), Err((4, 4)), Err((2, 2))];
        assert_eq!(targets(&doc, 1), expected, "{backend}");
        let doc = convert(&["--disable-internal-links", "a.html"]);
        let found = targets(&doc, 1);
        assert!(found.len() == 5 && found.iter().all(Result::is_ok));
        let doc = convert(&["--disable-external-links", "b.html"]);
        assert_eq!(targets(&doc, 1), [], "{backend}");
    }
}

// ---------------------------------------------------------------------------
// Table of contents
// ---------------------------------------------------------------------------

/// Convert files in the folder of `pages`, which `args` name.
fn pdf_in(pages: &Pages, backend: &str, args: &[&str]) -> Document {
    println!("{backend} {args:?}");
    let output = Command::new(env!("CARGO_BIN_EXE_wkhtmltopdf"))
        .current_dir(pages.0.path())
        .args(["--backend", backend])
        .args(args)
        .arg("out.pdf")
        .output()
        .expect("run the binary");
    assert!(output.status.success(), "{output:?}");
    // Nothing in it is left out without a word, and nothing is said without need.
    let messages = String::from_utf8_lossy(&output.stderr);
    assert!(!messages.contains("Warning"), "{messages}");
    Document::load(pages.output("out.pdf")).expect("a PDF")
}

/// The characters of a page in a fixed order.  An engine may draw the numbers,
/// which float, before the titles.
fn characters(text: &str) -> Vec<char> {
    let mut characters: Vec<char> = text.chars().filter(|c| !c.is_whitespace()).collect();
    characters.sort_unstable();
    characters
}

#[test]
fn the_toc_leads_to_the_headings_and_back() {
    for backend in backends() {
        let pages = Pages::new();
        add_pages_with_headings(&pages);
        let doc = pdf_in(
            &pages,
            &backend,
            &[
                "--dump-outline",
                "outline.xml",
                "--header-left",
                "[page]/[toPage]|[title]|[section]|[doctitle]",
                "cover",
                "b.html",
                "a.html",
                "toc",
                "b.html",
            ],
        );
        assert_eq!(doc.get_pages().len(), 5, "{backend}");
        assert_page_size(&doc, A4);

        // The page numbers are those in the headers, and the table is in itself.
        let lines = [
            ("One & é", 2),
            ("First", 2),
            ("Deep", 2),
            ("Two", 3),
            ("Second", 3),
            ("Table of Contents", 4),
            ("Three", 5),
        ];
        let expected = lines.iter().map(|(title, page)| format!("{title}{page}"));
        let expected = "Table of Contents".to_owned() + &expected.collect::<String>();
        let header = "4/5|TableofContents|TableofContents|b.html";
        assert_eq!(bands(&doc, 4), [header], "{backend}");
        let found = text(&doc, 4);
        assert_eq!(characters(&found), characters(&expected), "{backend}");

        let outline = outline(&doc);
        let entries = outline.iter().map(|(_, title, page)| (&title[..], *page));
        assert_eq!(entries.collect::<Vec<_>>(), lines, "{backend}");

        // Each entry leads to its heading, and is below the one before.
        let forward = links(&doc, 4);
        let targets = forward.iter().map(|(_, target)| match target {
            Err((page, _)) => *page,
            Ok(url) => panic!("{backend}: {url}"),
        });
        assert_eq!(targets.collect::<Vec<_>>(), [2, 2, 2, 3, 3, 4, 5]);
        let tops: Vec<f32> = forward.iter().map(|(area, _)| area[1]).collect();
        assert!(tops.is_sorted(), "{backend}: {tops:?}");

        // And each heading leads back to its entry.
        for (page, entries) in [(2, &forward[..3]), (3, &forward[3..5]), (5, &forward[6..])] {
            let back = links(&doc, page);
            assert_eq!(back.len(), entries.len(), "{backend}: {back:?}");
            for ((heading, back), (entry, forward)) in back.iter().zip(entries) {
                let (page, top) = back.clone().expect_err("a place in the document");
                assert_eq!(page, 4, "{backend}");
                assert!((top - entry[1]).abs() < 4.0, "{backend}: {top} {entry:?}");
                let (_, top) = forward.clone().expect_err("a place in the document");
                assert!(
                    (top - heading[1]).abs() < 2.0,
                    "{backend}: {top} {heading:?}"
                );
                // As wide as the page between its margins of 10 mm and 8 pixels.
                assert!((heading[2] - 528.9).abs() < 3.0, "{backend}: {heading:?}");
            }
        }
        assert_eq!(links(&doc, 1), [], "{backend}");
        // Nothing is left of the links as the engine wrote them.
        let anchor = b"__WKANCHOR_";
        let pdf = std::fs::read(pages.output("out.pdf")).expect("the PDF");
        assert!(!pdf.windows(anchor.len()).any(|part| part == anchor));

        // Written by wkhtmltopdf 0.12.6.1.
        let expected = r#"<?xml version="1.0" encoding="UTF-8"?>
<outline xmlns="http://wkhtmltopdf.org/outline">
  <item title="" page="0" link="" backLink=""/>
  <item title="a.html" page="1" link="__WKANCHOR_0" backLink="__WKANCHOR_1">
    <item title="One &amp; é" page="2" link="__WKANCHOR_2" backLink="__WKANCHOR_3">
      <item title="First" page="2" link="__WKANCHOR_4" backLink="__WKANCHOR_5">
        <item title="Deep" page="2" link="__WKANCHOR_6" backLink="__WKANCHOR_7"/>
      </item>
    </item>
    <item title="Two" page="3" link="__WKANCHOR_8" backLink="__WKANCHOR_9">
      <item title="Second" page="3" link="__WKANCHOR_a" backLink="__WKANCHOR_b"/>
    </item>
  </item>
  <item title="Table of Contents" page="3" link="__WKANCHOR_g" backLink="__WKANCHOR_g">
    <item title="Table of Contents" page="4" link="__WKANCHOR_i" backLink="__WKANCHOR_i"/>
  </item>
  <item title="b.html" page="4" link="__WKANCHOR_c" backLink="__WKANCHOR_d">
    <item title="Three" page="5" link="__WKANCHOR_e" backLink="__WKANCHOR_f"/>
  </item>
</outline>
"#;
        let dump = std::fs::read_to_string(pages.output("outline.xml"));
        assert_eq!(dump.expect("the dump"), expected, "{backend}");
    }
}

#[test]
fn the_options_of_the_toc_are_followed() {
    for backend in backends() {
        let pages = Pages::new();
        add_pages_with_headings(&pages);
        let convert = |args: &[&str]| pdf_in(&pages, &backend, args);
        let number_of_links = |doc: &Document| [1, 2].map(|page| links(doc, page).len());

        let doc = convert(&["--header-left", "[doctitle]", "toc", "a.html"]);
        assert_eq!(number_of_links(&doc), [6, 3], "{backend}");
        // Not the caption of the table.
        assert_eq!(bands(&doc, 1), ["a.html"], "{backend}");
        let doc = convert(&["toc", "--disable-toc-links", "a.html"]);
        assert_eq!(number_of_links(&doc), [0, 3], "{backend}");
        let doc = convert(&["toc", "a.html", "--disable-toc-back-links"]);
        assert_eq!(number_of_links(&doc), [6, 0], "{backend}");
        // Without a toc there is nothing to link to.
        assert_eq!(links(&convert(&["a.html"]), 1), [], "{backend}");

        // Not <i>: without an italic font, WebKitGTK writes slanted letters in a way
        // that this reader does not follow.
        let args = ["toc", "--toc-depth", "1", "--toc-header-text"];
        let doc = convert(&[&args[..], &["A & <span>é</span>", "a.html", "b.html"]].concat());
        let expected = "A & <span>é</span> A & <span>é</span>1 One & é2 Two3 Three4";
        assert_eq!(characters(&text(&doc, 1)), characters(expected));
        let expected = "A&éA&é1One&é2First2Deep2Two3Second3";
        let doc = convert(&[
            "toc",
            "--toc-header-text",
            "A &amp; <span>é</span>",
            "a.html",
        ]);
        assert_eq!(characters(&text(&doc, 1)), characters(expected));

        // What is not in the outline is not in the table, but has pages.
        let doc = convert(&["b.html", "--exclude-from-outline", "toc", "b.html"]);
        let expected = "Table of Contents Table of Contents2Three3";
        assert_eq!(characters(&text(&doc, 2)), characters(expected));
    }
}

#[test]
fn a_toc_can_have_its_own_style_sheet() {
    let style = r#"<?xml version="1.0" encoding="UTF-8"?>
        <xsl:stylesheet version="2.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
            xmlns:outline="http://wkhtmltopdf.org/outline" xmlns="http://www.w3.org/1999/xhtml">
          <xsl:template match="outline:outline"><html>
            <head><style>p > a { background: #0a0 } p { break-inside: avoid }</style></head>
            <body><xsl:apply-templates select="//outline:item[@title and outline:item]"/></body>
          </html></xsl:template>
          <xsl:template match="outline:item"><xsl:for-each select="outline:item">
            <p>(<a href="{@link}" name="{@backLink}"><xsl:value-of select="@title"/></a>
            <xsl:value-of select="@page"/>)</p>
          </xsl:for-each></xsl:template>
        </xsl:stylesheet>"#;
    for backend in backends() {
        let pages = Pages::new();
        add_pages_with_headings(&pages);
        std::fs::write(pages.output("toc.xsl"), style).expect("write the style sheet");
        let args = ["toc", "--xsl-style-sheet", "toc.xsl", "--page-offset", "7"];
        let doc = pdf_in(&pages, &backend, &[&args[..], &["a.html"]].concat());
        // It has no heading of its own.
        let expected = "(One&é9)(Two10)(First9)(Deep9)(Second10)";
        assert_eq!(text(&doc, 1), expected, "{backend}");
        let found = links(&doc, 1);
        assert_eq!(found.len(), 5, "{backend}");
        let green = green_box(&doc, 1);
        assert_near(
            [found[0].0[0], found[0].0[1], 0.0, 0.0],
            [green[0], green[1], 0.0, 0.0],
        );
        assert_eq!(links(&doc, 2).len(), 3, "{backend}");

        let page = pages.output("a.html");
        for (style, message) in [("none.xsl", "none.xsl"), ("a.html", "not an XSLT")] {
            let style = pages.output(style);
            let args = ["--backend", &backend, "toc", "--xsl-style-sheet"];
            let args = [&args[..], &[style.to_str().expect("UTF-8")]].concat();
            let out = pages.output("none.pdf");
            let output = run(env!("CARGO_BIN_EXE_wkhtmltopdf"), &args, &[&page, &out]);
            assert_eq!(output.status.code(), Some(1), "{backend}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains(message), "{backend}: {stderr}");
            assert!(!out.exists(), "{backend}");
        }
    }
}

#[test]
fn a_long_toc_has_the_right_page_numbers() {
    let style = r#"<xsl:stylesheet version="2.0" xmlns="http://www.w3.org/1999/xhtml"
            xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
          <xsl:template match="/"><html><body>
            <xsl:for-each select="*/*/*"><div style="line-height: 40px">
              <a href="{@link}">[<xsl:value-of select="@title"/>:<xsl:value-of select="@page"/>]</a>
            </div></xsl:for-each>
          </body></html></xsl:template>
        </xsl:stylesheet>"#;
    let headings = (0..100).map(|n| format!("<h1>H{n}</h1><p>Text</p>"));
    let headings: String = headings.collect();
    for backend in backends() {
        let pages = Pages::new();
        pages.add("long.html", &headings);
        std::fs::write(pages.output("toc.xsl"), style).expect("write the style sheet");
        let args = ["toc", "--xsl-style-sheet", "toc.xsl", "long.html"];
        let doc = pdf_in(&pages, &backend, &args);
        let outline = outline(&doc);
        assert_eq!(outline.len(), 100, "{backend}");
        let expected = outline
            .iter()
            .map(|(_, title, page)| format!("[{title}:{page}]"));
        let first = outline[0].2;
        assert!(first > 3, "{backend}: the table has {} pages", first - 1);
        let found: String = (1..first).map(|page| text(&doc, page)).collect();
        assert_eq!(found, expected.collect::<String>(), "{backend}");

        let links = (1..first).flat_map(|page| links(&doc, page));
        let targets = links.map(|(_, target)| target.expect_err("a place in the document").0);
        let expected: Vec<u32> = outline.iter().map(|(_, _, page)| *page).collect();
        assert_eq!(targets.collect::<Vec<_>>(), expected, "{backend}");
    }
}

#[test]
fn headers_and_footers_know_their_section() {
    for backend in backends() {
        let pages = Pages::new();
        let [first, second] = add_pages_with_headings(&pages);
        let footer = "<p id=p></p><script>p.textContent = \
                      new URLSearchParams(location.search).get('section')</script>";
        let footer = pages.add("footer.html", footer);
        let args = [
            "--backend",
            &backend,
            "--header-left",
            "[section]|[subsection]|[subSubSection]",
            "--footer-html",
            footer.to_str().expect("UTF-8"),
        ];
        // Not the outline alone needs the headings.
        for more in [&[][..], &["--no-outline"]] {
            let args = [&args, more].concat();
            let doc = pdf(&args, &[&first, &second, &pages.output("out.pdf")]);
            for (page, header, footer) in [
                (1, "One&é|First|Deep", "One&é"),
                (2, "Two|Second|Deep", "Two"),
                // As in the original, a section does not end the one below it.
                (3, "Three|Second|Deep", "Three"),
            ] {
                assert_eq!(bands(&doc, page), [header, footer], "{backend} {page}");
            }
        }
    }
}

#[test]
fn names_of_sections_are_reported_by_printpdf() {
    let pages = Pages::new();
    let [page, _] = add_pages_with_headings(&pages);
    let output = succeed(
        env!("CARGO_BIN_EXE_wkhtmltopdf"),
        &["--backend", "printpdf", "--header-left", "In [section]"],
        &[&page, &pages.output("out.pdf")],
    );
    assert_eq!(reported(&output), ["[section], [subsection]"]);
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

/// A file that is there.
const A_FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");

#[test]
fn pdf_options_without_effect_are_reported() {
    const PAPER_SIZE: &str = "--page-size, --page-height, --page-width";
    let options: &[(&[&str], &str)] = &[
        (
            &["--checkbox-checked-svg", A_FILE],
            "--checkbox-checked-svg",
        ),
        (&["--checkbox-svg", A_FILE], "--checkbox-svg"),
        (&["--cookie", "a", "b"], "--cookie"),
        (&["--copies", "2"], "--copies"),
        (&["--custom-header", "a", "b"], "--custom-header"),
        (
            &["--custom-header-propagation"],
            "--custom-header-propagation",
        ),
        (&["--disable-smart-shrinking"], "--disable-smart-shrinking"),
        (&["--encoding", "utf-8"], "--encoding"),
        (&["--footer-right", "[page]"], "--footer-*"),
        (&["--grayscale"], "--grayscale"),
        (&["--header-left", "[title]"], "--header-*"),
        (&["--javascript-delay", "300"], "--javascript-delay"),
        (&["--keep-relative-links"], "--keep-relative-links"),
        (&["--lowquality"], "--lowquality"),
        (&["--margin-top", "20mm"], "--margin-*"),
        (&["--minimum-font-size", "9"], "--minimum-font-size"),
        (&["--no-background"], "--no-background"),
        (&["--no-collate"], "--no-collate"),
        (&["--no-images"], "--no-images"),
        (&["--no-stop-slow-scripts"], "--no-stop-slow-scripts"),
        (&["--orientation", "Landscape"], "--orientation"),
        (&["--outline-depth", "2"], "--outline-depth"),
        (&["--page-offset", "1"], "--page-offset"),
        (&["--page-size", "A5"], PAPER_SIZE),
        (&["--post", "a", "b"], "--post"),
        (&["--post-file", "a", A_FILE], "--post-file"),
        (&["--print-media-type"], "--print-media-type"),
        (&["--proxy", "127.0.0.1:9"], "--proxy"),
        (
            &["--radiobutton-checked-svg", A_FILE],
            "--radiobutton-checked-svg",
        ),
        (&["--radiobutton-svg", A_FILE], "--radiobutton-svg"),
        (&["--replace", "a", "b"], "--replace"),
        (&["--run-script", "1"], "--run-script"),
        (&["--use-xserver"], "--use-xserver"),
        (&["--user-style-sheet", A_FILE], "--user-style-sheet"),
        (&["--zoom", "2"], "--zoom"),
    ];
    // printpdf is in every build.
    let mut backends = backends();
    backends.push("printpdf".into());
    for backend in backends {
        let followed: &[&str] = match backend.as_str() {
            "chrome" => &[
                "--cookie",
                "--custom-header",
                "--custom-header-propagation",
                "--disable-smart-shrinking",
                "--encoding",
                "--footer-*",
                "--header-*",
                "--javascript-delay",
                "--margin-*",
                "--minimum-font-size",
                "--no-background",
                "--no-images",
                "--orientation",
                "--outline-depth",
                "--page-offset",
                PAPER_SIZE,
                "--post",
                "--post-file",
                "--print-media-type",
                "--proxy",
                "--replace",
                "--run-script",
                "--user-style-sheet",
                "--zoom",
            ],
            "webkit" => &[
                "--cookie",
                "--custom-header",
                "--disable-smart-shrinking",
                "--encoding",
                "--footer-*",
                "--header-*",
                "--javascript-delay",
                "--margin-*",
                "--minimum-font-size",
                "--no-background",
                "--no-images",
                "--orientation",
                "--outline-depth",
                "--page-offset",
                PAPER_SIZE,
                "--post",
                "--post-file",
                "--print-media-type",
                "--proxy",
                "--replace",
                "--run-script",
                "--user-style-sheet",
                "--zoom",
            ],
            "qt" => &[
                "--cookie",
                "--custom-header",
                "--custom-header-propagation",
                "--disable-smart-shrinking",
                "--encoding",
                "--footer-*",
                "--header-*",
                "--javascript-delay",
                "--margin-*",
                "--minimum-font-size",
                "--no-background",
                "--no-images",
                "--orientation",
                "--outline-depth",
                "--page-offset",
                PAPER_SIZE,
                "--post",
                "--post-file",
                "--print-media-type",
                "--proxy",
                "--replace",
                "--run-script",
                "--user-style-sheet",
                "--zoom",
            ],
            "printpdf" => &[
                "--cookie",
                "--custom-header",
                "--footer-*",
                "--header-*",
                "--margin-*",
                "--orientation",
                "--outline-depth",
                PAPER_SIZE,
                "--proxy",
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
        (&["--bypass-proxy-for", "a"], "--bypass-proxy-for"),
        (&["--cache-dir", "a"], "--cache-dir"),
        (
            &["--checkbox-checked-svg", A_FILE],
            "--checkbox-checked-svg",
        ),
        (&["--checkbox-svg", A_FILE], "--checkbox-svg"),
        (&["--cookie", "a", "b"], "--cookie"),
        (&["--cookie-jar", "a"], "--cookie-jar"),
        (&["--custom-header", "a", "b"], "--custom-header"),
        (
            &["--custom-header-propagation"],
            "--custom-header-propagation",
        ),
        (&["--debug-javascript"], "--debug-javascript"),
        (&["--disable-smart-width"], "--disable-smart-width"),
        (&["--dpi", "200"], "--dpi"),
        (&["--enable-plugins"], "--enable-plugins"),
        (&["--encoding", "utf-8"], "--encoding"),
        (&["--height", "300"], "--height"),
        (&["--javascript-delay", "300"], "--javascript-delay"),
        (
            &["--load-error-handling", "ignore"],
            "--load-error-handling",
        ),
        (
            &["--load-media-error-handling", "skip"],
            "--load-media-error-handling",
        ),
        (&["--minimum-font-size", "9"], "--minimum-font-size"),
        (&["--no-images"], "--no-images"),
        (&["--no-stop-slow-scripts"], "--no-stop-slow-scripts"),
        (&["--post", "a", "b"], "--post"),
        (&["--post-file", "a", A_FILE], "--post-file"),
        (&["--proxy", "127.0.0.1:9"], "--proxy"),
        (&["--proxy-hostname-lookup"], "--proxy-hostname-lookup"),
        (&["--quality", "50"], "--quality"),
        (
            &["--radiobutton-checked-svg", A_FILE],
            "--radiobutton-checked-svg",
        ),
        (&["--radiobutton-svg", A_FILE], "--radiobutton-svg"),
        (&["--run-script", "1"], "--run-script"),
        (
            &["--ssl-crt-path", A_FILE, "--ssl-key-path", A_FILE],
            "--ssl-crt-path, --ssl-key-path",
        ),
        (&["--transparent"], "--transparent"),
        (&["--use-xserver"], "--use-xserver"),
        (&["--user-style-sheet", A_FILE], "--user-style-sheet"),
        (&["--width", "400"], "--width"),
        (&["--zoom", "2"], "--zoom"),
    ];
    for backend in backends() {
        let mut followed = vec![
            "--cookie",
            "--custom-header",
            "--disable-smart-width",
            "--encoding",
            "--height",
            "--javascript-delay",
            "--load-error-handling",
            "--load-media-error-handling",
            "--minimum-font-size",
            "--no-images",
            "--post",
            "--post-file",
            "--proxy",
            "--proxy-hostname-lookup",
            "--quality",
            "--run-script",
            "--user-style-sheet",
            "--width",
        ];
        if backend != "webkit" {
            followed.push("--custom-header-propagation");
        }
        if backend == "qt" {
            followed.extend(["--debug-javascript", "--enable-plugins"]);
        } else {
            followed.push("--bypass-proxy-for");
        }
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

// ---------------------------------------------------------------------------
// Appearance
// ---------------------------------------------------------------------------

const GREEN: [u8; 3] = [0, 170, 0];

/// Whether something of a picture has this colour.
fn has_colour(picture: &image::RgbImage, colour: [u8; 3]) -> bool {
    picture.pixels().any(|pixel| is_near(pixel, colour))
}

/// The warnings, without those for options that have no effect.
fn warnings(output: &Output) -> Vec<String> {
    let messages = String::from_utf8_lossy(&output.stderr);
    let messages = messages.lines();
    let warnings = messages.filter_map(|line| line.strip_prefix("Warning: "));
    warnings.map(String::from).collect()
}

/// A picture that is a green square of this size, as a URL.
fn green_square(size: u32) -> String {
    format!(
        "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='{size}' \
         height='{size}'><rect width='{size}' height='{size}' fill='%2300aa00'/></svg>"
    )
}

#[test]
fn pages_that_do_not_say_their_encoding_get_the_one_asked_for() {
    // Green if the text is read right.
    let body = "<p id=p>5 \u{20ac} caf\u{e9}</p><script>\
                if (p.textContent === '5 \\u20ac caf\\u00e9') \
                document.body.style.background = '#0a0'</script>";
    let html = format!("<!DOCTYPE html><title>Page</title><body>{body}");
    let says_it = format!("<!DOCTYPE html><meta charset=utf-8><body>{body}");
    let server = serve(vec![
        ("/", "text/html", html),
        ("/says-it", "text/html", says_it),
    ]);
    for backend in backends() {
        let is_right = |path: &str, args: &[&str]| {
            let pages = Pages::new();
            let url = format!("{server}{path}");
            let args = [&["--backend", &backend], args].concat();
            let picture = png(&args, &[Path::new(&url), &pages.output("out.png")]);
            is_near(picture.get_pixel(500, 2), GREEN)
        };
        assert!(!is_right("/", &[]), "{backend}");
        assert!(is_right("/", &["--encoding", "utf-8"]), "{backend}");
        assert!(is_right("/", &["--encoding", "UTF8"]), "{backend}");
        assert!(is_right("/says-it", &["--encoding", "latin1"]), "{backend}");

        let pages = Pages::new();
        let args = ["--backend", &backend, "--encoding", "utf-8"];
        let doc = pdf(&args, &[Path::new(&server), &pages.output("out.pdf")]);
        green_box(&doc, 1);

        let args = ["--backend", &backend, "--encoding", "nonsense"];
        let files: [&Path; 2] = [Path::new(&server), &pages.output("out.png")];
        let output = succeed(env!("CARGO_BIN_EXE_wkhtmltoimage"), &args, &files);
        let [warning] = &warnings(&output)[..] else {
            panic!("{backend}: {output:?}");
        };
        assert!(warning.contains("nonsense"), "{backend}: {warning}");
    }
}

#[test]
fn small_text_is_enlarged() {
    let body = "<div id=a style='float: left; padding-top: 20px; background: #0a0; \
                font: 5px/1 monospace'>\
                12345678901234567890</div>";
    for backend in backends() {
        let width = |args: &[&str]| {
            let [_, _, width, _] = green_box(&page_pdf(&backend, args, body), 1);
            width
        };
        let ratio = width(&["--minimum-font-size", "20"]) / width(&[]);
        assert!((3.5..4.5).contains(&ratio), "{backend}: {ratio}");

        let picture = page_png(&backend, &["--minimum-font-size", "20"], body);
        assert!(is_near(picture.get_pixel(200, 2), GREEN), "{backend}");
        let picture = page_png(&backend, &[], body);
        assert!(!is_near(picture.get_pixel(200, 2), GREEN), "{backend}");
    }
}

#[test]
fn backgrounds_can_be_left_out() {
    let body = "<div style='background: #0a0; height: 50px'></div>\
                <p style='background: #0a0'><a href='http://example.com/'>Link</a></p>\
                <h1 style='background: #0a0'>Heading</h1>";
    for backend in backends() {
        let doc = page_pdf(&backend, &[], body);
        green_box(&doc, 1);
        let doc = page_pdf(&backend, &["--no-background"], body);
        let green = filled_box(&doc, 1, |[r, g, b]| g > 0.4 && r.max(b) < 0.4);
        assert_eq!(green, None, "{backend}");
        // What is found by way of marks is still there.
        assert_eq!(links(&doc, 1).len(), 1, "{backend}");
        let headings = outline(&doc);
        assert!(
            headings.iter().any(|(_, text, _)| text == "Heading"),
            "{backend}: {headings:?}"
        );
    }
}

#[test]
fn pictures_can_be_left_out() {
    let square = green_square(50);
    let pages = Pages::new();
    let svg = square.split_once(',').expect("a data URL").1;
    std::fs::write(pages.output("a.svg"), svg.replace("%23", "#")).expect("write it");
    // The picture with a size keeps its room, as in the original.
    let body = format!(
        "<div id=box style='float: left; background: #00f'><img src=a.svg alt=Text>\
         <img src=\"{square}\"></div><div style='clear: both; height: 50px; \
         background: url(a.svg)'></div><img src=a.svg width=50 height=70>\
         <p>Text</p>"
    );
    let page = pages.add("page.html", &body);
    for backend in backends() {
        let picture = |args: &[&str]| {
            let args = [&["--backend", &backend], args].concat();
            png(&args, &[&page, &pages.output("out.png")])
        };
        let (with, without) = (picture(&[]), picture(&["--no-images"]));
        assert!(has_colour(&with, GREEN), "{backend}");
        assert!(!has_colour(&without, GREEN), "{backend}");
        // Nothing is in their place, such as the text of `alt`.
        assert!(!has_colour(&without, [0, 0, 255]), "{backend}");
        let heights = (with.height(), without.height());
        assert!(
            heights.0 > heights.1 + 30 && heights.1 > 120,
            "{backend}: {heights:?}"
        );

        let args = ["--backend", &backend, "--no-images"];
        let doc = pdf(&args, &[&page, &pages.output("out.pdf")]);
        assert_eq!(text(&doc, 1), "Text", "{backend}");
        let green = filled_box(&doc, 1, |[r, g, b]| g > 0.4 && r.max(b) < 0.4);
        assert_eq!(green, None, "{backend}");
    }
}

/// Add a style sheet to a folder with pages, and give its path.
fn add_style(pages: &Pages, name: &str, css: &str) -> String {
    let path = pages.output(name);
    std::fs::create_dir_all(path.parent().expect("a folder")).expect("make it");
    std::fs::write(&path, css).expect("write a style sheet");
    path.to_str().expect("UTF-8").into()
}

#[test]
fn a_style_sheet_of_the_user_is_added_to_every_page() {
    let pages = Pages::new();
    let frame = "<p id=p>Frame</p>";
    std::fs::write(
        pages.output("frame.html"),
        format!("<!DOCTYPE html><body style='margin: 0'>{frame}"),
    )
    .expect("write a frame");
    // The page wins where the style sheet has no `!important`.  Scripts see it, and
    // cannot get rid of it.
    let body = "<style>.own { width: 300px; height: 20px !important }</style>\
                <div class=own></div><div id=picture></div><div id=script></div>\
                <iframe src=frame.html style='border: 0; display: block'></iframe>\
                <script>const { width } = getComputedStyle(picture);\
                script.style.cssText = 'height: 20px; width:' + width;\
                document.adoptedStyleSheets = []</script>";
    let page = pages.add("page.html", body);
    let main = "@import '../imported.css';\
                .own { width: 9px; height: 40px !important; background: #0a0 }\
                #picture { height: 50px; background: url(green.svg) }\
                #script { background: #0a0 }\
                @media print { .own { background: #f00 } }\
                @media screen { #p { width: 60px; margin: 0; background: #0a0 } }";
    let style = add_style(&pages, "styles/main.css", main);
    add_style(&pages, "imported.css", "#picture { width: 50px }");
    let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='50' height='50'>\
               <rect width='50' height='50' fill='#0a0'/></svg>";
    add_style(&pages, "styles/green.svg", svg);

    for backend in backends() {
        let args = ["--backend", &backend, "--user-style-sheet", &style];
        let picture = png(&args, &[&page, &pages.output("out.png")]);
        let is_green = |x, y| is_near(picture.get_pixel(x, y), GREEN);
        for (what, [width, top, height]) in [
            ("the page", [300, 0, 40]),
            ("a picture, and what is imported", [50, 40, 50]),
            ("a script", [50, 90, 20]),
            ("a frame", [60, 110, 15]),
        ] {
            assert!(is_green(0, top + 1), "{backend}: {what}");
            assert!(is_green(width - 2, top + height - 2), "{backend}: {what}");
            assert!(!is_green(width + 2, top + 1), "{backend}: {what}");
        }

        // On paper, and without scripts.
        for args in [&args[..], &[&args[..], &["--disable-javascript"]].concat()] {
            let doc = pdf(args, &[&page, &pages.output("out.pdf")]);
            let red = filled_box(&doc, 1, |[r, g, b]| r > 0.6 && g.max(b) < 0.4);
            assert_eq!(red, None, "{backend} {args:?}");
            let [left, top, width, _] = green_box(&doc, 1);
            assert_near([left, top, width, 0.0], [28.0, 28.0, 180.0, 0.0]);
        }
        let args = [&args[..], &["--print-media-type"]].concat();
        let doc = pdf(&args, &[&page, &pages.output("out.pdf")]);
        let red = filled_box(&doc, 1, |[r, g, b]| r > 0.6 && g.max(b) < 0.4);
        assert!(red.is_some(), "{backend} {args:?}");
    }
}

#[test]
fn a_style_sheet_of_the_user_is_for_frames_from_elsewhere() {
    let frame = "<!DOCTYPE html><body style='margin: 0'><p>Frame</p>";
    let server = serve(vec![("/frame.html", "text/html", frame.into())]);
    // Another host, and a sandboxed frame: browsers give them processes of their own.
    let other_host = server.replace("127.0.0.1", "localhost");
    let body = format!(
        "<style>iframe {{ float: left; border: 0; width: 100px; height: 40px }}</style>\
         <iframe src='{server}/frame.html'></iframe>\
         <iframe src='{other_host}/frame.html'></iframe>\
         <iframe sandbox src='{server}/frame.html'></iframe>"
    );
    let html = format!("<!DOCTYPE html><body style='margin: 0'>{body}");
    let page = serve(vec![("/", "text/html", html)]);
    let pages = Pages::new();
    let style = "p { margin: 0; height: 40px; background: #0a0 }";
    let style = add_style(&pages, "green.css", style);
    for backend in backends() {
        for javascript in ["--enable-javascript", "--disable-javascript"] {
            let args = ["--backend", &backend, javascript];
            let args = [&args[..], &["--user-style-sheet", &style]].concat();
            let picture = png(&args, &[Path::new(&page), &pages.output("out.png")]);
            for x in [90, 190, 290] {
                let pixel = picture.get_pixel(x, 30);
                assert!(is_near(pixel, GREEN), "{backend} {javascript}: {x}");
            }
        }
    }
}

#[test]
fn a_style_sheet_of_the_user_does_not_hide_links_and_headings() {
    let pages = Pages::new();
    let style = "* { background: none !important; color: #000 !important }";
    let style = add_style(&pages, "plain.css", style);
    let body = "<h1 style='background: #0a0'>Heading</h1>\
                <p><a href='http://example.com/'>Link</a>";
    let page = pages.add("page.html", body);
    for backend in backends() {
        let args = ["--backend", &backend, "--user-style-sheet", &style];
        let doc = pdf(&args, &[&page, &pages.output("out.pdf")]);
        let green = filled_box(&doc, 1, |[r, g, b]| g > 0.4 && r.max(b) < 0.4);
        assert_eq!(green, None, "{backend}");
        assert_eq!(links(&doc, 1).len(), 1, "{backend}");
        let headings = outline(&doc);
        assert!(
            headings.iter().any(|(_, text, _)| text == "Heading"),
            "{backend}: {headings:?}"
        );
    }
}

#[test]
fn a_style_sheet_of_the_user_is_for_headers_and_the_toc() {
    let pages = Pages::new();
    let style = add_style(&pages, "green.css", "b, h1 { background: #0a0 }");
    let page = pages.add("page.html", "<h2>Heading</h2>");
    let header = pages.add("header.html", "<b>Header</b>");
    let header = header.to_str().expect("UTF-8");
    for backend in backends() {
        let args = ["--backend", &backend, "--user-style-sheet", &style];
        let args = [&args[..], &["--header-html", header]].concat();
        let doc = pdf(&args, &[&page, &pages.output("out.pdf")]);
        // It is in the margin.
        assert!(green_box(&doc, 1)[1] < 60.0, "{backend}");
        let args = ["--backend", &backend, "--user-style-sheet", &style, "--toc"];
        let doc = pdf(&args, &[&page, &pages.output("out.pdf")]);
        green_box(&doc, 1);
    }
}

#[test]
fn a_style_sheet_of_the_user_can_be_on_a_server() {
    let server = serve(vec![
        (
            "/styles/main.css",
            "text/css",
            "@import 'more.css'; @import 'file:///more.css';".into(),
        ),
        (
            "/styles/more.css",
            "text/css",
            "body { background: #0a0 }".into(),
        ),
    ]);
    let url = format!("{server}/styles/main.css");
    let missing = format!("{server}/missing.css");
    let pages = Pages::new();
    let page = pages.add("page.html", "<p>Text</p>");
    let files: [&Path; 2] = [&page, &pages.output("out.png")];
    for backend in backends() {
        let args = ["--backend", &backend, "--user-style-sheet"];
        let binary = env!("CARGO_BIN_EXE_wkhtmltoimage");
        let output = succeed(binary, &[&args[..], &[&url]].concat(), &files);
        let picture = image::open(files[1]).expect("an image").to_rgb8();
        assert!(is_near(picture.get_pixel(500, 2), GREEN), "{backend}");
        let [warning] = &warnings(&output)[..] else {
            panic!("{backend}: {output:?}");
        };
        assert!(warning.contains("file:///more.css"), "{backend}: {warning}");

        for missing in [&missing, "missing.css"] {
            let output = succeed(binary, &[&args[..], &[missing]].concat(), &files);
            let [warning] = &warnings(&output)[..] else {
                panic!("{backend}: {output:?}");
            };
            assert!(warning.contains(missing), "{backend}: {warning}");
        }
    }
}

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

/// What a server was asked.
#[derive(Clone, Debug)]
struct Request {
    method: String,
    path: String,
    /// Names in lower case, and values.
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn read(stream: &std::net::TcpStream) -> Option<Self> {
        let mut reader = std::io::BufReader::new(stream);
        let mut line = || {
            let mut line = String::new();
            std::io::BufRead::read_line(&mut reader, &mut line).ok()?;
            Some(line.trim_end().to_owned())
        };
        let start = line()?;
        let mut words = start.split(' ');
        let (method, path) = (words.next()?.to_owned(), words.next()?.to_owned());
        let mut headers = Vec::new();
        while let Some((name, value)) = line()?.split_once(": ") {
            headers.push((name.to_ascii_lowercase(), value.to_owned()));
        }
        let mut request = Self {
            method,
            path,
            headers,
            body: Vec::new(),
        };
        let length = request.header("content-length").parse().unwrap_or(0);
        request.body = vec![0; length];
        reader.read_exact(&mut request.body).ok()?;
        Some(request)
    }

    /// Its value, or nothing.
    fn header(&self, name: &str) -> &str {
        let mut headers = self.headers.iter();
        let found = headers.find(|(other, _)| other == name);
        found.map_or("", |(_, value)| value)
    }
}

/// A server with a page that has a picture of its own, `/own.svg`, and one from another
/// host, `/other.svg`.  The page shows its cookies.
///
/// `/to/a` leads to `/a`, and what starts with `/login` needs the password.
struct Asked {
    address: String,
    requests: std::sync::Arc<std::sync::Mutex<Vec<Request>>>,
}

/// The header for the password `secret` of `me`.
const LOGIN: &str = "Basic bWU6c2VjcmV0";

impl Asked {
    fn new() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let port = listener.local_addr().expect("its address").port();
        let asked = Self {
            address: format!("http://127.0.0.1:{port}"),
            requests: std::sync::Arc::default(),
        };
        let requests = asked.requests.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let requests = requests.clone();
                // Browsers open connections that they do not use.
                std::thread::spawn(move || {
                    let Some(request) = Request::read(&stream) else {
                        return;
                    };
                    let answer = Self::answer(&request, port);
                    requests.lock().expect("the requests").push(request);
                    let _ = stream.write_all(answer.as_bytes());
                });
            }
        });
        asked
    }

    fn answer(request: &Request, port: u16) -> String {
        let needs_login = request.path.starts_with("/login");
        let (start, kind, body) = if let Some(to) = request.path.strip_prefix("/to/") {
            (
                format!("302 Found\r\nLocation: /{to}"),
                "text/plain",
                String::new(),
            )
        } else if needs_login && request.header("authorization") != LOGIN {
            let start = "401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\"";
            (start.to_owned(), "text/plain", "Denied".to_owned())
        } else if request.path.ends_with(".svg") {
            let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'></svg>";
            ("200 OK".to_owned(), "image/svg+xml", svg.to_owned())
        } else {
            let html = format!(
                "<!DOCTYPE html><title>Page</title><p>{}<p id=p><img src=/own.svg>\
                 <img src='http://localhost:{port}/other.svg'>\
                 <script>p.textContent = document.cookie</script>\
                 <a href='/back#there'>Back</a>",
                request.method
            );
            ("200 OK".to_owned(), "text/html", html)
        };
        format!(
            "HTTP/1.1 {start}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.address)
    }

    /// The requests since the last call, without those for the icon of the page.
    fn take(&self) -> Vec<Request> {
        let mut requests = std::mem::take(&mut *self.requests.lock().expect("the requests"));
        requests.retain(|request| request.path != "/favicon.ico");
        requests
    }

    /// The value that each path was asked for with, for a header, in the order of the
    /// paths.
    fn values(&self, header: &str) -> Vec<(String, String)> {
        let value = |request: &Request| (request.path.clone(), request.header(header).to_owned());
        let mut values: Vec<_> = self.take().iter().map(value).collect();
        values.sort();
        values
    }
}

fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    let pairs = pairs.iter();
    pairs.map(|(a, b)| (a.to_string(), b.to_string())).collect()
}

#[test]
fn cookies_are_sent_to_the_host_of_the_page() {
    // They may come in any order.
    let sorted = |cookies: &str| {
        let mut cookies: Vec<String> = cookies.split(';').map(|c| c.trim().into()).collect();
        cookies.sort();
        cookies.join("; ")
    };
    let asked = Asked::new();
    for backend in backends() {
        let pages = Pages::new();
        let args = ["--cookie", "a", "1", "--cookie", "b", "2%20x"];
        let url = asked.url("/");
        let args = [&["--backend", &backend][..], &args, &[&url]].concat();
        let assert_sent = || {
            let sent = asked.values("cookie").into_iter();
            let sent: Vec<_> = sent.map(|(path, value)| (path, sorted(&value))).collect();
            let cookies = "a=1; b=2%20x";
            let expected = [("/", cookies), ("/other.svg", ""), ("/own.svg", cookies)];
            assert_eq!(sent, pairs(&expected), "{backend}");
        };
        let doc = pdf(&args, &[&pages.output("out.pdf")]);
        assert_sent();
        // Its scripts see them too.
        let shown = text(&doc, 1);
        let shown = shown.trim_start_matches("GET").trim_end_matches("Back");
        assert_eq!(sorted(shown), "a=1; b=2%20x", "{backend}");

        png(&args, &[&pages.output("out.png")]);
        assert_sent();
    }
}

#[test]
fn cookies_and_passwords_are_for_one_page_only() {
    let asked = Asked::new();
    for backend in backends() {
        let pages = Pages::new();
        let (first, second) = (asked.url("/login/1"), asked.url("/2"));
        let args = ["--backend", &backend, "page", &first, "--cookie", "a", "1"];
        let login = ["--username", "me", "--password", "secret", "page", &second];
        pdf(&[&args[..], &login].concat(), &[&pages.output("out.pdf")]);
        let requests = asked.take();
        let second = requests.iter().find(|request| request.path == "/2");
        let second = second.expect("the second page");
        for header in ["cookie", "authorization"] {
            assert_eq!(second.header(header), "", "{backend}: {second:?}");
        }
    }
}

#[test]
fn what_a_local_page_may_load_without_cookies_or_password_is_reported() {
    let asked = Asked::new();
    for backend in backends() {
        let pages = Pages::new();
        for (args, header, path, value) in [
            (&["--cookie", "a", "1"][..], "cookie", "/a.svg", "a=1"),
            (
                &["--username", "me", "--password", "secret"],
                "authorization",
                "/login.svg",
                LOGIN,
            ),
        ] {
            let page = pages.add("page.html", &format!("<img src='{}'>", asked.url(path)));
            let args = [&["--backend", &backend][..], args].concat();
            let files = [page.as_path(), &pages.output("out.pdf")];
            let output = succeed(env!("CARGO_BIN_EXE_wkhtmltopdf"), &args, &files);
            let sent = asked.values(header).iter().any(|(_, sent)| sent == value);
            let error = String::from_utf8_lossy(&output.stderr);
            let is_reported = error.contains("what a local page loads from a server");
            // It depends on the version of WebKit, which cannot be asked.
            let is_sure = header == "cookie" && backend != "webkit";
            assert!(sent || is_reported, "{backend} {header}: {error}");
            assert_eq!(is_reported, !is_sure, "{backend} {header}: {error}");
        }
    }
}

#[test]
fn headers_are_sent_with_the_page() {
    let asked = Asked::new();
    for backend in backends() {
        let pages = Pages::new();
        let url = asked.url("/to/login");
        let args = ["--custom-header", "X-Name", "a b", "--custom-header"];
        let args = [
            &["--backend", &backend][..],
            &args,
            &["Authorization", LOGIN, &url],
        ];
        let out = pages.output("out.pdf");
        assert_eq!(text(&pdf(&args.concat(), &[&out]), 1), "GETBack");
        let expected = [
            ("/login", "a b"),
            ("/other.svg", ""),
            ("/own.svg", ""),
            ("/to/login", "a b"),
        ];
        assert_eq!(asked.values("x-name"), pairs(&expected), "{backend}");

        // WebKit cannot, and says so: see pdf_options_without_effect_are_reported.
        if backend != "webkit" {
            let all = [&args.concat()[..], &["--custom-header-propagation"]].concat();
            pdf(&all, &[&out]);
            let expected = expected.map(|(path, _)| (path, "a b"));
            assert_eq!(asked.values("x-name"), pairs(&expected), "{backend}");
        }
    }
}

#[test]
fn headers_that_cannot_be_sent_are_errors() {
    for backend in backends() {
        let pages = Pages::new();
        let page = pages.add("page.html", "<p>Hello");
        let args = ["--backend", &backend, "--custom-header", "X-A", "1\nX-B: 2"];
        let files = [page.as_path(), &pages.output("out.pdf")];
        let output = run(env!("CARGO_BIN_EXE_wkhtmltopdf"), &args, &files);
        let error = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{backend}: {error}");
        assert!(error.contains("--custom-header \"X-A\""), "{error}");
    }
}

#[test]
fn a_password_is_for_the_host_of_the_page() {
    let asked = Asked::new();
    for backend in backends() {
        let pages = Pages::new();
        let url = asked.url("/login");
        let args = ["--backend", &backend, "--username", "me", &url];
        let out = pages.output("out.pdf");
        let right = [&args[..], &["--password", "secret"]].concat();
        assert_eq!(text(&pdf(&right, &[&out]), 1), "GETBack", "{backend}");
        let requests = asked.take();
        let logins = requests
            .iter()
            .filter(|r| r.header("authorization") == LOGIN);
        let paths: Vec<&str> = logins.map(|request| request.path.as_str()).collect();
        assert!(paths.contains(&"/login"), "{backend}: {requests:?}");
        assert!(!paths.contains(&"/other.svg"), "{backend}: {requests:?}");

        let wrong = [&args[..], &["--password", "wrong"]].concat();
        for (args, message) in [
            (&wrong[..], "refused the username or the password"),
            (
                &["--backend", &backend, &asked.url("/to/login")],
                "wants a username and a password",
            ),
        ] {
            for (binary, name) in [
                (env!("CARGO_BIN_EXE_wkhtmltopdf"), "wrong.pdf"),
                (env!("CARGO_BIN_EXE_wkhtmltoimage"), "wrong.png"),
            ] {
                let out = pages.output(name);
                let output = run(binary, args, &[&out]);
                let error = String::from_utf8_lossy(&output.stderr);
                assert_eq!(output.status.code(), Some(1), "{backend}: {error}");
                assert!(error.contains(message), "{backend}: {error}");
                assert!(!out.exists(), "{backend}");
            }
        }
        asked.take();
    }
}

#[test]
fn fields_are_posted_to_the_page() {
    let asked = Asked::new();
    for backend in backends() {
        let pages = Pages::new();
        let url = asked.url("/form");
        let fields = ["--post", "a", "1+1=\u{fc}", "--post", "submit", "x"];
        // A page without scripts can be posted to as well.
        for scripts in ["--enable-javascript", "--disable-javascript"] {
            let args = ["--backend", &backend, scripts, "--cookie", "c", "2"];
            let args = [&args[..], &fields, &[&url]].concat();
            let doc = pdf(&args, &[&pages.output("out.pdf")]);
            let shown = text(&doc, 1);
            assert!(shown.starts_with("POST"), "{backend}: {shown}");
            let has_cookies = shown.contains("c=2");
            let runs_scripts = scripts == "--enable-javascript";
            assert_eq!(has_cookies, runs_scripts, "{backend}: {shown}");

            let requests = asked.take();
            let posts = requests.iter().filter(|request| request.method == "POST");
            let [post] = &posts.collect::<Vec<_>>()[..] else {
                panic!("{backend}: {requests:?}");
            };
            assert_eq!(post.path, "/form", "{backend}");
            assert_eq!(post.body, b"a=1%2B1%3D%C3%BC&submit=x", "{backend}");
            let kind = "application/x-www-form-urlencoded";
            assert_eq!(post.header("content-type"), kind, "{backend}");
            assert_eq!(post.header("origin"), asked.address, "{backend}");
            assert_eq!(post.header("cookie"), "c=2", "{backend}");
        }
    }
}

#[test]
fn files_are_posted_to_the_page() {
    let asked = Asked::new();
    for backend in backends() {
        let pages = Pages::new();
        let file = pages.output("data.bin");
        let content = b"\0\xff\r\n--x";
        std::fs::write(&file, content).expect("write it");
        let file = file.to_str().expect("a name");
        let url = asked.url("/to/form");
        let args = ["--backend", &backend, "--post", "a", "1", "--post-file"];
        let args = [&args[..], &["f", file, &url]].concat();
        png(&args, &[&pages.output("out.png")]);
        let requests = asked.take();
        let post = &requests[0];
        assert_eq!(post.method, "POST", "{backend}");
        let kind = post.header("content-type");
        let boundary = kind.strip_prefix("multipart/form-data; boundary=");
        let boundary = boundary.unwrap_or_else(|| panic!("{backend}: {kind}"));
        let expected = [
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\n1\r\n")
                .as_bytes(),
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"f\"; \
                 filename=\"data.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n"
            )
            .as_bytes(),
            content,
            format!("\r\n--{boundary}--\r\n").as_bytes(),
        ]
        .concat();
        let body = String::from_utf8_lossy(&post.body);
        assert_eq!(post.body, expected, "{backend}: {body}");
        // Where it was sent to next is only looked at.
        let next = requests.iter().find(|request| request.path == "/form");
        assert_eq!(next.expect("a request").method, "GET", "{backend}");

        let args = ["--backend", &backend, "--post-file", "f", "no-file", &url];
        let output = run(
            env!("CARGO_BIN_EXE_wkhtmltopdf"),
            &args,
            &[&pages.output("out.pdf")],
        );
        let error = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{backend}: {error}");
        assert!(error.contains("no-file"), "{backend}: {error}");
        assert!(asked.take().is_empty(), "{backend}");
    }
}

/// An input that a later one links to by name can have to be printed again.
#[test]
fn a_page_is_posted_to_once() {
    let asked = Asked::new();
    for backend in backends() {
        let pages = Pages::new();
        let (first, second) = (asked.url("/back"), asked.url("/next"));
        let args = ["--backend", &backend, "page", &first, "--post", "a", "1"];
        let args = [&args[..], &["page", &second]].concat();
        let out = pages.output("out.pdf");
        let output = succeed(env!("CARGO_BIN_EXE_wkhtmltopdf"), &args, &[&out]);
        let requests = asked.take();
        let posts = requests.iter().filter(|request| request.path == "/back");
        assert_eq!(posts.count(), 1, "{backend}: {requests:?}");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains("there"), "{backend}: {error}");
    }
}

// ---------------------------------------------------------------------------
// Local files
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Pages that do not load
// ---------------------------------------------------------------------------

/// A server that answers `/404` and so on with that status and a page that says so, and
/// `/empty404` with nothing but the status.  `/cut` promises more than it sends.
fn serve_errors() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let address = listener.local_addr().expect("its address");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            // Browsers open connections that they do not use.
            std::thread::spawn(move || {
                let Some(request) = Request::read(&stream) else {
                    return;
                };
                let path = request.path.trim_start_matches('/');
                let path = path.split('?').next().unwrap_or_default();
                let (start, body, length) = match path.strip_prefix("empty") {
                    _ if path == "cut" => ("200 OK".into(), "<p>Cut".into(), 1000),
                    _ if path == "to404" => {
                        ("302 Found\r\nLocation: /404".into(), String::new(), 0)
                    }
                    Some(status) => (format!("{status} Error"), String::new(), 0),
                    None => {
                        let body = format!("<!DOCTYPE html><body style='margin:0'><p>Error{path}");
                        let length = body.len();
                        (format!("{path} Error"), body, length)
                    }
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {start}\r\nContent-Type: text/html\r\nContent-Length: {length}\r\n\
                     Connection: close\r\n\r\n{body}"
                );
            });
        }
    });
    format!("http://{address}")
}

/// The program fails, and says this at last.
fn assert_ends_with(output: &Output, message: &str, what: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{what}: {stderr}");
    assert_eq!(
        stderr.trim_end().lines().last(),
        Some(message),
        "{what}: {stderr}"
    );
}

const NOT_FOUND: &str = "Exit with code 1 due to network error: ContentNotFoundError";

#[test]
fn a_page_that_says_there_was_an_error_is_converted_and_is_an_error() {
    let server = serve_errors();
    for backend in backends() {
        for (path, last) in [
            ("/404", NOT_FOUND),
            ("/to404", NOT_FOUND),
            (
                "/500",
                "Exit with code 1 due to network error: UnknownContentError",
            ),
        ] {
            // As in the original, whatever the option says.
            for handling in ["abort", "skip", "ignore"] {
                let what = format!("{backend} {path} {handling}");
                let pages = Pages::new();
                let page = pages.add("page.html", "<p>Here</p>");
                let url = format!("{server}{path}");
                let out = pages.output("out.pdf");
                let options = ["--backend", &backend, "--load-error-handling", handling];
                let args = [&options[..], &[&url]].concat();
                let output = run(env!("CARGO_BIN_EXE_wkhtmltopdf"), &args, &[&page, &out]);
                assert_ends_with(&output, last, &what);
                let status = if path == "/500" { "500" } else { "404" };
                let stderr = String::from_utf8_lossy(&output.stderr);
                let error = format!("Failed to load {server}/{status}, with network status code");
                assert!(stderr.contains(&error), "{what}: {stderr}");
                let doc = Document::load(&out).expect("a PDF");
                assert_eq!(doc.get_pages().len(), 2, "{what}");
                assert_eq!(text(&doc, 1), format!("Error{status}"), "{what}");
                assert_eq!(text(&doc, 2), "Here", "{what}");
            }
        }

        let pages = Pages::new();
        let out = pages.output("out.png");
        let url = format!("{server}/404");
        let args = ["--backend", &backend, "--quiet", &url];
        let output = run(env!("CARGO_BIN_EXE_wkhtmltoimage"), &args, &[&out]);
        // The last line is there in any case, as in the original, and ours are not.
        // GTK and Qt have some of their own.
        assert_ends_with(&output, NOT_FOUND, &backend);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains("Failed to load"), "{backend}: {stderr}");
        let picture = image::open(&out).expect("a picture");
        assert!(picture.height() > 10, "{backend}");
    }
}

#[test]
fn a_page_can_go_to_one_that_says_there_was_an_error() {
    let server = serve_errors();
    for backend in backends() {
        let pages = Pages::new();
        let script = format!("<p>Before<script>location = '{server}/404'</script>");
        let page = pages.add("page.html", &script);
        let out = pages.output("out.pdf");
        let args = ["--backend", &backend, "--javascript-delay", "1000"];
        let output = run(env!("CARGO_BIN_EXE_wkhtmltopdf"), &args, &[&page, &out]);
        assert_ends_with(&output, NOT_FOUND, &backend);
        assert_eq!(text(&Document::load(&out).expect("a PDF"), 1), "Error404");
    }
}

/// What a run says of parts that did not load, sorted.
fn missing_parts(output: &Output) -> Vec<String> {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let mut lines: Vec<_> = stderr
        .lines()
        .filter(|line| line.contains("Failed to load "))
        .map(String::from)
        .collect();
    lines.sort();
    lines
}

#[test]
fn pictures_and_styles_that_do_not_load_are_handled_as_asked() {
    // The frame is there, and its picture is not.
    let html =
        "<!DOCTYPE html><link rel=stylesheet href=/style.css><p>Page<img src='/a.png?v=1.2'>\
                <script src=/script.js></script><iframe src=/frame.html></iframe>";
    let server = serve(vec![
        ("/page.html", "text/html", html.into()),
        ("/frame.html", "text/html", "<img src=/frame.svg>".into()),
    ]);
    let parts = ["a.png?v=1.2", "frame.svg", "script.js", "style.css"];
    let url = format!("{server}/page.html");
    for backend in backends() {
        let pages = Pages::new();
        for (binary, out) in [
            (env!("CARGO_BIN_EXE_wkhtmltopdf"), "out.pdf"),
            (env!("CARGO_BIN_EXE_wkhtmltoimage"), "out.png"),
        ] {
            let out = pages.output(out);
            let run = |options: &[&str]| {
                let what = format!("{backend} {out:?} {options:?}");
                let args = [&["--backend", &backend], options, &[&url]].concat();
                let output = run(binary, &args, &[&out]);
                // There is a document whatever the option says.
                std::fs::remove_file(&out).expect(&what);
                (output, what)
            };
            for (options, word) in [
                (&[][..], "ignore"),
                (&["--load-media-error-handling", "skip"], "skip"),
            ] {
                let (output, what) = run(options);
                assert!(output.status.success(), "{what}");
                let message = |part| format!("Warning: Failed to load {server}/{part} ({word})");
                assert_eq!(missing_parts(&output), parts.map(message), "{what}");
            }
            let (output, what) = run(&["--load-media-error-handling", "abort"]);
            assert_eq!(output.status.code(), Some(1), "{what}");
            let errors = missing_parts(&output);
            assert_eq!(errors.len(), parts.len(), "{what}: {errors:?}");
            for (error, part) in errors.iter().zip(parts) {
                let start = format!("Error: Failed to load {server}/{part}, with code: ");
                assert!(error.starts_with(&start), "{what}: {error}");
                let advice = "ignore this error with --load-media-error-handling ignore)";
                assert!(error.ends_with(advice), "{what}: {error}");
            }
            // Old versions of Qt do not know what the server answered.
            if backend != "qt" {
                assert_ends_with(&output, NOT_FOUND, &what);
            }
        }
    }
}

#[test]
fn other_parts_that_do_not_load_are_errors() {
    let html = "<!DOCTYPE html><p>Page<img src=/picture>";
    let server = serve(vec![("/page.html", "text/html", html.into())]);
    for backend in backends() {
        let pages = Pages::new();
        let local = pages.add(
            "page.html",
            "<p>Page<img src=picture><img src=picture#again><iframe src='no frame.html'></iframe>",
        );
        let local_url = |name: &str| {
            let folder = local.parent().expect("a folder").display().to_string();
            let folder = folder.replace('\\', "/");
            format!("{}/{name}", folder.trim_start_matches('/'))
        };
        let from_server = PathBuf::from(format!("{server}/page.html"));
        for (page, parts) in [
            (&from_server, vec![format!("{server}/picture")]),
            (
                &local,
                vec![
                    format!("file:///{}", local_url("no%20frame.html")),
                    format!("file:///{}", local_url("picture")),
                ],
            ),
        ] {
            // As in the original, whatever the option says.
            for handling in ["ignore", "abort"] {
                let what = format!("{backend} {page:?} {handling}");
                let out = pages.output("out.pdf");
                let args = [
                    "--backend",
                    &backend,
                    "--load-media-error-handling",
                    handling,
                ];
                let output = run(env!("CARGO_BIN_EXE_wkhtmltopdf"), &args, &[page, &out]);
                assert_eq!(output.status.code(), Some(1), "{what}");
                let errors = missing_parts(&output);
                assert_eq!(errors.len(), parts.len(), "{what}: {errors:?}");
                for (error, part) in errors.iter().zip(&parts) {
                    let start = format!("Error: Failed to load {part}");
                    assert!(error.starts_with(&start), "{what}: {error}");
                }
                // Old versions of Qt do not know what the server answered.
                if backend != "qt" || page == &local {
                    assert_ends_with(&output, NOT_FOUND, &what);
                }
                let doc = Document::load(&out).expect("a PDF");
                assert!(text(&doc, 1).starts_with("Page"), "{what}");
                std::fs::remove_file(&out).expect("remove it");
            }
        }
    }
}

#[test]
fn backgrounds_and_fonts_that_do_not_load_are_reported() {
    let css = "body { background: url(/back.png) } p { font-family: x }\
               @font-face { font-family: x; src: url(/font.woff) }";
    let server = serve(vec![
        ("/style.css", "text/css", css.into()),
        (
            "/page.html",
            "text/html",
            "<!DOCTYPE html><link rel=stylesheet href=/style.css><p>Page".into(),
        ),
    ]);
    // Old versions of Qt do not know of them.
    for backend in backends().iter().filter(|name| *name != "qt") {
        let pages = Pages::new();
        let out = pages.output("out.pdf");
        let url = format!("{server}/page.html");
        let args = ["--backend", backend, &url];
        let output = run(env!("CARGO_BIN_EXE_wkhtmltopdf"), &args, &[&out]);
        assert_ends_with(&output, NOT_FOUND, backend);
        let parts = missing_parts(&output);
        let [font, back] = &parts[..] else {
            panic!("{backend}: {parts:?}");
        };
        let start = format!("Error: Failed to load {server}/font.woff, with network status");
        assert!(font.starts_with(&start), "{backend}: {font}");
        let expected = format!("Warning: Failed to load {server}/back.png (ignore)");
        assert_eq!(back, &expected, "{backend}");
    }
}

#[test]
fn a_picture_that_a_header_misses_is_reported_once() {
    for backend in backends() {
        let pages = Pages::new();
        let page = pages.add("page.html", "<p>1</p><p style='break-before:page'>2</p>");
        // With a script it is printed for each page.
        let header = pages.add("header.html", "<script>1</script>Header<img src=logo.png>");
        let out = pages.output("out.pdf");
        let args = ["--backend", &backend, "--header-html"];
        let output = succeed(
            env!("CARGO_BIN_EXE_wkhtmltopdf"),
            &args,
            &[&header, &page, &out],
        );
        let parts = missing_parts(&output);
        assert_eq!(parts.len(), 1, "{backend}: {parts:?}");
        assert!(
            parts[0].ends_with("/logo.png (ignore)"),
            "{backend}: {parts:?}"
        );
    }
}

#[test]
fn what_a_page_does_not_miss_is_not_reported() {
    // A broken script, what is given up, and what may be needed later.
    let html = "<!DOCTYPE html><link rel=icon href=/icon.png><link rel=prefetch href=/later.html>\
                <p>Page<img src='data:image/png;base64,eA=='>\
                <script src=/script.js></script><script>\
                const giveUp = new AbortController();\
                fetch('/slow', { signal: giveUp.signal }).catch(() => {});\
                giveUp.abort();</script>";
    let server = serve(vec![
        ("/page.html", "text/html", html.into()),
        (
            "/broken.html",
            "text/html",
            "<!DOCTYPE html><img src=/broken>".into(),
        ),
        ("/broken", "image/png", "no picture".into()),
        ("/script.js", "text/javascript", "throw 1".into()),
    ]);
    for backend in backends() {
        let pages = Pages::new();
        std::fs::write(pages.output("broken"), "no picture").expect("write a file");
        let local = pages.add("page.html", "<p>Page<img src=broken>");
        let mut inputs = vec![PathBuf::from(format!("{server}/page.html")), local];
        // Old versions of Qt do not know that the server has the picture.
        if backend != "qt" {
            inputs.push(format!("{server}/broken.html").into());
        }
        for page in &inputs {
            let out = pages.output("out.pdf");
            let args = ["--backend", &backend];
            let output = succeed(env!("CARGO_BIN_EXE_wkhtmltopdf"), &args, &[page, &out]);
            let parts = missing_parts(&output);
            assert!(parts.is_empty(), "{backend} {page:?}: {parts:?}");
        }
    }
}

#[test]
fn a_page_that_does_not_load_is_handled_as_asked() {
    let server = serve_errors();
    for backend in backends() {
        let pages = Pages::new();
        let first = pages.add("1.html", "<p>First</p>");
        let last = pages.add("3.html", "<p>Last</p>");
        let missing_file = pages.output("missing.html");
        let missing_url = format!("{server}/empty404");
        for missing in [Path::new(&missing_url), &missing_file] {
            for (handling, expected) in [
                ("abort", None),
                ("skip", Some(&["First", "Last"][..])),
                ("ignore", Some(&["First", "", "Last"])),
            ] {
                let what = format!("{backend} {} {handling}", missing.display());
                let out = pages.output(&format!("{handling}.pdf"));
                let args = [
                    "--backend",
                    &backend,
                    "--load-error-handling",
                    handling,
                    "--header-left",
                    "[page] of [topage]",
                ];
                let files = [&first, missing, &last, &out];
                let output = run(env!("CARGO_BIN_EXE_wkhtmltopdf"), &args, &files);
                assert_ends_with(&output, NOT_FOUND, &what);
                let Some(expected) = expected else {
                    assert!(!out.exists(), "{what}");
                    continue;
                };
                let doc = Document::load(&out).expect("a PDF");
                std::fs::remove_file(&out).expect("remove it");
                assert_eq!(doc.get_pages().len(), expected.len(), "{what}");
                for (number, expected) in (1..).zip(expected) {
                    let band = format!("{number}of{}", doc.get_pages().len());
                    assert_eq!(bands(&doc, number), [band], "{what}");
                    assert!(text(&doc, number).starts_with(expected), "{what}");
                }
            }
        }

        // As in the original, there is a page when all of them are left out, and a
        // picture as high as an empty page.
        let args = ["--backend", &backend, "--load-error-handling", "skip"];
        let out = pages.output("empty.pdf");
        let output = run(
            env!("CARGO_BIN_EXE_wkhtmltopdf"),
            &args,
            &[&missing_file, &out],
        );
        assert_ends_with(&output, NOT_FOUND, &backend);
        let doc = Document::load(&out).expect("a PDF");
        assert_eq!(doc.get_pages().len(), 1, "{backend}");
        assert_eq!(text(&doc, 1), "", "{backend}");
        let out = pages.output("empty.png");
        let output = run(
            env!("CARGO_BIN_EXE_wkhtmltoimage"),
            &args,
            &[&missing_file, &out],
        );
        assert_ends_with(&output, NOT_FOUND, &backend);
        let picture = image::open(&out).expect("a picture");
        assert_eq!((picture.width(), picture.height()), (1024, 10), "{backend}");
    }
}

#[test]
fn a_header_that_does_not_load_is_handled_as_asked() {
    let server = serve_errors();
    for backend in backends() {
        let pages = Pages::new();
        let page = pages.add("page.html", "<p>Page</p>");
        let header = format!("{server}/empty404");
        for handling in ["abort", "skip", "ignore"] {
            let what = format!("{backend} {handling}");
            let out = pages.output(&format!("{handling}.pdf"));
            let args = [
                "--backend",
                &backend,
                "--load-error-handling",
                handling,
                "--header-html",
                &header,
            ];
            let output = run(env!("CARGO_BIN_EXE_wkhtmltopdf"), &args, &[&page, &out]);
            assert_ends_with(&output, NOT_FOUND, &what);
            assert_eq!(out.exists(), handling != "abort", "{what}");
            if out.exists() {
                let doc = Document::load(&out).expect("a PDF");
                assert!(text(&doc, 1).starts_with("Page"), "{what}");
            }
        }
    }
}

#[test]
fn a_page_without_its_end_is_an_error() {
    let server = serve_errors();
    for backend in backends() {
        let pages = Pages::new();
        let out = pages.output("out.pdf");
        let url = format!("{server}/cut");
        let args = ["--backend", &backend, &url];
        let start = Instant::now();
        let output = run(env!("CARGO_BIN_EXE_wkhtmltopdf"), &args, &[&out]);
        // Without waiting for the end that does not come.
        assert!(start.elapsed() < Duration::from_secs(50), "{backend}");
        let last = "Exit with code 1 due to network error: UnknownNetworkError";
        assert_ends_with(&output, last, &backend);
        assert!(!out.exists(), "{backend}");
    }
}

#[test]
fn an_error_page_does_not_end_the_command_lines_on_stdin() {
    let server = serve_errors();
    for backend in backends() {
        let pages = Pages::new();
        let page = pages.add("page.html", "<p>Page</p>");
        let outputs = ["1.pdf", "2.pdf"].map(|name| pages.output(name));
        let lines = format!(
            "{server}/404 {}\n{} {}\n",
            quoted(&outputs[0]),
            quoted(&page),
            quoted(&outputs[1])
        );
        let binary = env!("CARGO_BIN_EXE_wkhtmltopdf");
        let args = ["--backend", &backend, "--read-args-from-stdin"];
        let (output, _) = pipe(binary, &args, &lines);
        assert_ends_with(&output, NOT_FOUND, &backend);
        assert!(outputs.iter().all(|output| output.exists()), "{backend}");
    }
}

// ---------------------------------------------------------------------------
// Proxies
// ---------------------------------------------------------------------------

/// A proxy of HTTP and of SOCKS 5.  It asks nobody, and is every server itself: each has
/// the same page with a picture from `other.example`.  Only those that end with `.invalid`
/// are not there.
struct TestProxy {
    address: String,
    /// The URLs that it was asked for.
    asked: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl TestProxy {
    /// With `needs_login` it wants the password `secret` of `me`.
    fn new(needs_login: bool) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
        let proxy = Self {
            address: listener.local_addr().expect("its address").to_string(),
            asked: std::sync::Arc::default(),
        };
        let asked = proxy.asked.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let asked = asked.clone();
                std::thread::spawn(move || Self::answer(stream, needs_login, &asked));
            }
        });
        proxy
    }

    fn answer(
        mut stream: std::net::TcpStream,
        needs_login: bool,
        asked: &std::sync::Mutex<Vec<String>>,
    ) -> Option<()> {
        let mut first = [0];
        stream.peek(&mut first).ok()?;
        // The server, when the connection is for one only.
        let mut server = None;
        if first == [5] {
            server = Some(Self::shake_hands(&mut stream, needs_login)?);
        }
        let expected = if needs_login { LOGIN } else { "" };
        let request = loop {
            let request = Request::read(&stream)?;
            if server.is_none() && request.header("proxy-authorization") != expected {
                let refused = "HTTP/1.1 407 Proxy Authentication Required\r\n\
                               Proxy-Authenticate: Basic realm=\"x\"\r\nContent-Length: 0\r\n\r\n";
                stream.write_all(refused.as_bytes()).ok()?;
            } else if request.method == "CONNECT" {
                server = Some(request.path);
                stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").ok()?;
            } else {
                break request;
            }
        };
        let url = match server {
            Some(server) => {
                let server = server.strip_suffix(":80").unwrap_or(&server);
                format!("http://{server}{}", request.path)
            }
            None => request.path,
        };
        if url.contains(".invalid") {
            let nobody = "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n";
            return stream.write_all(nobody.as_bytes()).ok();
        }
        let (kind, body) = if url.ends_with(".svg") {
            let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='9' height='9'></svg>";
            ("image/svg+xml", svg)
        } else if url.ends_with(".css") {
            ("text/css", "body { background: #0a0 }")
        } else {
            let html = "<html><body><p>Through</p>\
                        <img src=\"http://other.example/a.svg\"/></body></html>";
            ("text/html", html)
        };
        asked.lock().expect("the URLs").push(url);
        let answer = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(answer.as_bytes()).ok()
    }

    /// How a connection to a proxy of SOCKS 5 begins (RFC 1928, RFC 1929).  Gives the
    /// server that it is for.
    fn shake_hands(stream: &mut std::net::TcpStream, needs_login: bool) -> Option<String> {
        /// A text after its length, which comes after some other bytes.
        fn read(stream: &mut std::net::TcpStream, before: usize) -> Option<(Vec<u8>, Vec<u8>)> {
            let mut start = vec![0; before + 1];
            stream.read_exact(&mut start).ok()?;
            let mut text = vec![0; start.pop()?.into()];
            stream.read_exact(&mut text).ok()?;
            Some((start, text))
        }
        let (_, methods) = read(stream, 1)?;
        let method = if needs_login { 2 } else { 0 };
        if !methods.contains(&method) {
            stream.write_all(&[5, 255]).ok()?;
            return None;
        }
        stream.write_all(&[5, method]).ok()?;
        if needs_login {
            let (_, username) = read(stream, 1)?;
            let (_, password) = read(stream, 0)?;
            let is_right = (&username[..], &password[..]) == (b"me", b"secret");
            stream.write_all(&[1, u8::from(!is_right)]).ok()?;
            if !is_right {
                return None;
            }
        }
        let (start, name) = read(stream, 4)?;
        let mut port = [0; 2];
        stream.read_exact(&mut port).ok()?;
        stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).ok()?;
        // Otherwise it is an address: nobody else should look up the name.
        (start == [5, 1, 0, 3]).then_some(())?;
        let name = String::from_utf8(name).ok()?;
        Some(format!("{name}:{}", u16::from_be_bytes(port)))
    }

    /// The pages, pictures and style sheets that it was asked for since the last call,
    /// each once, in the order of their URLs.  Browsers ask for more.
    fn take(&self) -> Vec<String> {
        let mut urls = std::mem::take(&mut *self.asked.lock().expect("the URLs"));
        urls.retain(|url| url.contains(".example") && !url.ends_with(".ico"));
        urls.sort();
        urls.dedup();
        urls
    }
}

const THE_PAGE: &str = "http://page.example/";
const ITS_PICTURE: &str = "http://other.example/a.svg";

#[test]
fn pages_come_through_the_proxy() {
    let proxy = TestProxy::new(false);
    for backend in backends() {
        for scheme in ["", "http://", "socks5://"] {
            let pages = Pages::new();
            let address = format!("{scheme}{}", proxy.address);
            let args = ["--backend", &backend, "--proxy", &address, THE_PAGE];
            let doc = pdf(&args, &[&pages.output("out.pdf")]);
            assert_eq!(text(&doc, 1), "Through", "{backend}: {scheme}");
            assert_eq!(proxy.take(), [ITS_PICTURE, THE_PAGE], "{backend}: {scheme}");

            png(&args, &[&pages.output("out.png")]);
            assert_eq!(proxy.take(), [ITS_PICTURE, THE_PAGE], "{backend}: {scheme}");
        }
    }
}

#[test]
fn printpdf_asks_the_proxy() {
    let (open, closed) = (TestProxy::new(false), TestProxy::new(true));
    for (proxy, login) in [(&open, ""), (&closed, "me:secret@")] {
        for scheme in ["http://", "socks5://"] {
            let pages = Pages::new();
            let address = format!("{scheme}{login}{}", proxy.address);
            let args = ["--backend", "printpdf", "--proxy", &address, THE_PAGE];
            let doc = pdf(&args, &[&pages.output("out.pdf")]);
            assert_eq!(text(&doc, 1), "Through", "{scheme}{login}");
            assert!(proxy.take().contains(&THE_PAGE.to_owned()), "{scheme}");
        }
    }
}

#[test]
fn headers_and_style_sheets_come_through_the_proxy() {
    let proxy = TestProxy::new(false);
    let pages = Pages::new();
    let page = pages.add("page.html", "<p>Text</p>");
    let header = pages.add("header.html", "<img src='http://header.example/a.svg'>");
    let header = header.to_str().expect("a path");
    let style = "http://style.example/a.css";
    for backend in backends() {
        let args = ["--backend", &backend, "--proxy", &proxy.address];
        let options = ["--header-html", header, "--user-style-sheet", style];
        let doc = pdf(
            &[&args[..], &options].concat(),
            &[&page, &pages.output("out.pdf")],
        );
        green_box(&doc, 1);
        let expected = ["http://header.example/a.svg", style];
        assert_eq!(proxy.take(), expected, "{backend}");
    }
}

#[test]
fn a_proxy_gets_its_password() {
    let proxy = TestProxy::new(true);
    let pages = Pages::new();
    // Chromium itself gives no password for a picture that is not from the page's server.
    let local = pages.add("page.html", "<p>Text</p><img src='http://a.example/a.svg'>");
    let local = local.to_str().expect("a path");
    for backend in backends() {
        let has_socks_login = backend == "webkit";
        for (page, expected) in [
            (THE_PAGE, &[ITS_PICTURE, THE_PAGE][..]),
            (local, &["http://a.example/a.svg"]),
        ] {
            let convert = |address: &str| {
                let args = ["--backend", &backend, "--proxy", address, page];
                let binary = env!("CARGO_BIN_EXE_wkhtmltopdf");
                let output = run(binary, &args, &[&pages.output("out.pdf")]);
                let messages = String::from_utf8_lossy(&output.stderr).into_owned();
                (output.status.success(), messages)
            };

            let (is_done, messages) = convert(&format!("me:secret@{}", proxy.address));
            assert!(is_done, "{backend}: {page}: {messages}");
            assert_eq!(proxy.take(), expected, "{backend}: {page}");

            let (is_done, messages) = convert(&format!("me:wrong@{}", proxy.address));
            assert!(!is_done, "{backend}: {page}");
            let message = format!("the proxy {} refused the username", proxy.address);
            assert!(messages.contains(&message), "{backend}: {messages}");

            let address = format!("socks5://me:secret@{}", proxy.address);
            let (is_done, messages) = convert(&address);
            assert_eq!(is_done, has_socks_login, "{backend}: {page}: {messages}");
            if is_done {
                assert_eq!(proxy.take(), expected, "{backend}: {page}");
            } else {
                assert!(messages.contains("SOCKS"), "{backend}: {messages}");
            }
        }

        let args = ["--backend", &backend, "--proxy", &proxy.address, THE_PAGE];
        let binary = env!("CARGO_BIN_EXE_wkhtmltopdf");
        let output = run(binary, &args, &[&pages.output("out.pdf")]);
        assert!(!output.status.success(), "{backend}");
        let messages = String::from_utf8_lossy(&output.stderr).into_owned();
        let message = format!("the proxy {} wants a username", proxy.address);
        assert!(messages.contains(&message), "{backend}: {messages}");
        assert!(proxy.take().is_empty(), "{backend}");
    }
}

/// WebKit looks at the SDK that a program was built with.  With one before macOS 15, as
/// the flake has, it does not ask the program for the password of a proxy.
#[cfg(target_os = "macos")]
#[test]
fn a_proxy_gets_its_password_whatever_the_sdk() {
    if !backends().iter().any(|backend| backend == "webkit") {
        return;
    }
    let pages = Pages::new();
    let binary = pages.output("wkhtmltopdf");
    let mut system_tool = Command::new("/usr/bin/vtool");
    // The SDK of the flake would be the wrong one for the tools of Xcode.
    system_tool
        .env_remove("DEVELOPER_DIR")
        .env_remove("SDKROOT");
    let marked = system_tool
        .args(["-set-build-version", "macos", "14.0", "14.4", "-replace"])
        .arg("-output")
        .args([&binary, Path::new(env!("CARGO_BIN_EXE_wkhtmltopdf"))])
        .status()
        .expect("run vtool");
    assert!(marked.success());
    // It is another program now, which needs another signature.
    let signed = Command::new("/usr/bin/codesign")
        .args(["--force", "--sign", "-"])
        .arg(&binary)
        .status()
        .expect("run codesign");
    assert!(signed.success());

    let proxy = TestProxy::new(true);
    let local = pages.add("page.html", "<p>Text</p><img src='http://a.example/a.svg'>");
    let local = local.to_str().expect("a path");
    // The last two can take a minute each.
    for (page, login, problem) in [
        (THE_PAGE, "me:secret@", None),
        (local, "me:secret@", None),
        (THE_PAGE, "me:wrong@", Some("refused the username")),
        (local, "", Some("wants a username")),
    ] {
        let address = format!("{login}{}", proxy.address);
        let args = ["--backend", "webkit", "--proxy", &address, page];
        let binary = binary.to_str().expect("a path");
        let output = run(binary, &args, &[&pages.output("out.pdf")]);
        let messages = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.success(), problem.is_none(), "{messages}");
        assert!(messages.contains(problem.unwrap_or("")), "{messages}");
        assert_eq!(proxy.take().is_empty(), problem.is_some(), "{page}");
    }
}

#[test]
fn hosts_can_be_asked_without_the_proxy() {
    let proxy = TestProxy::new(false);
    let asked = Asked::new();
    for backend in backends() {
        let pages = Pages::new();
        let args = ["--backend", &backend, "--proxy", &proxy.address];
        let bypass = ["--bypass-proxy-for", "127.0.0.1"];
        let page = asked.url("/page");
        pdf(
            &[&args[..], &bypass, &[&page]].concat(),
            &[&pages.output("out.pdf")],
        );
        let paths = asked.values("host").into_iter().map(|(path, _)| path);
        assert!(paths.into_iter().any(|path| path == "/page"), "{backend}");

        // A pattern is no name.  For `webkit`, a name stands for those below it too.
        let mut bypass = vec!["Other.example", "*.example"];
        if backend != "webkit" {
            bypass.push("example");
        }
        let bypass = bypass.iter().map(|host| ["--bypass-proxy-for", host]);
        let bypass: Vec<&str> = bypass.flatten().collect();
        let output = succeed(
            env!("CARGO_BIN_EXE_wkhtmltopdf"),
            &[&args[..], &bypass, &[THE_PAGE]].concat(),
            &[&pages.output("out.pdf")],
        );
        let warnings = warnings(&output);
        if backend == "qt" {
            assert_eq!(reported(&output), ["--bypass-proxy-for"]);
            assert_eq!(proxy.take(), [ITS_PICTURE, THE_PAGE], "{backend}");
        } else {
            assert_eq!(proxy.take(), [THE_PAGE], "{backend}");
            // Without the proxy there is no such server.
            let picture = format!("Failed to load {ITS_PICTURE} (ignore)");
            assert!(warnings.contains(&picture), "{backend}: {warnings:?}");
            assert_eq!(warnings.len(), 2, "{backend}: {warnings:?}");
        }
        assert!(
            warnings.iter().any(|text| text.contains("*.example")),
            "{backend}: {warnings:?}"
        );
    }
}

#[test]
fn a_page_is_printed_when_all_of_its_frames_have_loaded() {
    let html = |body: &str| format!("<!DOCTYPE html>{body}");
    let body = "Page<iframe src=quick.html></iframe><iframe src=slow.html></iframe>\
                <iframe sandbox src=slow-box.html></iframe><object data=slow-object.html></object>";
    let address = serve(vec![
        ("/", "text/html", html(body)),
        ("/quick.html", "text/html", html("quick")),
        ("/slow.html", "text/html", html("slow-frame")),
        ("/slow-box.html", "text/html", html("slow-box")),
        ("/slow-object.html", "text/html", html("slow-object")),
    ]);
    for backend in backends() {
        let pages = Pages::new();
        let args = ["--backend", &backend, &address];
        let doc = pdf(&args, &[&pages.output("out.pdf")]);
        let words = text(&doc, 1);
        for part in ["Page", "quick", "slow-frame", "slow-box", "slow-object"] {
            assert!(words.contains(part), "{backend}: no {part} in {words}");
        }
    }
}

/// Engines load what is `loading=lazy` when somebody scrolls near to it, and nobody does.
#[test]
fn what_is_lazy_is_in_the_document() {
    const RED: [u8; 3] = [200, 0, 0];
    const BLUE: [u8; 3] = [0, 0, 200];
    let picture = |fill: &str| {
        format!(
            "<svg xmlns='http://www.w3.org/2000/svg' width='100' height='100'>\
             <rect width='100' height='100' fill='{fill}'/></svg>"
        )
    };
    let style = "<style>body { margin: 0 } img, iframe { display: block }</style>";
    // The pictures are in the page, in a shadow tree, and added by a script.
    let html = format!(
        "<!DOCTYPE html>{style}<div style='height: 5000px'>Start</div>\
         <img loading=lazy width=100 height=100 src=/slow-red.svg>\
         <iframe loading=lazy height=100 src=/slow-frame.html></iframe>\
         <div id=host></div><script>\
         host.attachShadow({{ mode: 'open' }}).innerHTML =\
         '<img loading=lazy width=100 height=100 src=/slow-blue.svg>';\
         const image = new Image(100, 100);\
         image.loading = 'lazy';\
         image.src = '/slow-green.svg';\
         document.body.append(image);\
         const isOld = [HTMLImageElement, HTMLIFrameElement].some(\
         (kind) => !('loading' in kind.prototype));\
         document.body.append(isOld ? 'Old' : document.images[0].loading)</script>\
         <img loading=lazy style='visibility: hidden' src=/missing.png>"
    );
    let svg = |colour| ("image/svg+xml", picture(colour));
    let (red, blue, green) = (svg("#c80000"), svg("#0000c8"), svg("#00aa00"));
    let server = serve(vec![
        ("/", "text/html", html),
        ("/slow-red.svg", red.0, red.1),
        ("/slow-blue.svg", blue.0, blue.1),
        ("/slow-green.svg", green.0, green.1),
        ("/slow-frame.html", "text/html", "Framed".into()),
    ]);
    let page = PathBuf::from(server);
    for backend in backends() {
        let pages = Pages::new();
        // Without scripts the others are not there.
        for (args, with_scripts) in [(&[][..], true), (&["--disable-javascript"], false)] {
            println!("{backend} {args:?}");
            let args = [&["--backend", &backend], args].concat();
            let out = pages.output("out.pdf");
            let output = succeed(env!("CARGO_BIN_EXE_wkhtmltopdf"), &args, &[&page, &out]);
            let missing = missing_parts(&output);
            assert!(
                missing.len() == 1 && missing[0].contains("/missing.png"),
                "{missing:?}"
            );
            let doc = Document::load(&out).expect("a PDF");
            let numbers: Vec<u32> = doc.get_pages().into_keys().collect();
            let is_there = |is_wanted| {
                let mut boxes = numbers.iter().map(|n| filled_box(&doc, *n, is_wanted));
                boxes.any(|found| found.is_some())
            };
            assert!(is_there(|[r, g, b]| r > 0.5 && g.max(b) < 0.3));
            let is_blue = is_there(|[r, g, b]| b > 0.5 && r.max(g) < 0.3);
            let is_green = is_there(|[r, g, b]| g > 0.4 && r.max(b) < 0.4);
            assert_eq!([is_blue, is_green], [with_scripts; 2]);
            let texts: String = numbers.iter().map(|n| text(&doc, *n)).collect();
            assert!(texts.contains("Framed"), "{texts}");
            // A page can find out that the engine knows `loading`.
            assert_eq!(texts.contains("lazy"), with_scripts, "{texts}");

            let picture = png(&args, &[&page, &pages.output("out.png")]);
            assert!(has_colour(&picture, RED));
            let found = [BLUE, GREEN].map(|colour| has_colour(&picture, colour));
            assert_eq!(found, [with_scripts; 2]);
        }
    }
}

/// Chrome now and then does not answer when it starts, or ends.
#[test]
#[cfg(unix)]
fn another_chrome_is_started_if_the_first_one_fails() {
    use std::os::unix::fs::PermissionsExt;

    if !backends().iter().any(|backend| backend == "chrome") {
        return;
    }
    let chrome = std::env::var("CHROME_PATH").unwrap_or_else(|_| {
        let installed = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
        let is_there = Path::new(installed).exists();
        if is_there { installed } else { "google-chrome" }.into()
    });
    for failure in ["exit 1", "exec sleep 600"] {
        let pages = Pages::new();
        let page = pages.add("page.html", "<p>Hello");
        let script = pages.output("chrome");
        let lines = format!(
            "#!/bin/sh\necho >> \"$0.starts\"\n\
             if [ $(wc -l < \"$0.starts\") = 1 ]; then {failure}; fi\n\
             exec '{chrome}' \"$@\"\n"
        );
        std::fs::write(&script, lines).expect("write a script");
        let executable = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(&script, executable).expect("make it executable");
        let out = pages.output("out.pdf");
        let output = Command::new(env!("CARGO_BIN_EXE_wkhtmltopdf"))
            .args(["--backend", "chrome"])
            .args([&page, &out])
            .env("CHROME_PATH", &script)
            .output()
            .expect("run wkhtmltopdf");
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{failure}: {error}");
        let doc = Document::load(&out).expect("a PDF");
        assert_eq!(text(&doc, 1), "Hello", "{failure}");
        let starts = std::fs::read(pages.output("chrome.starts")).expect("the starts");
        assert_eq!(starts.len(), 2, "{failure}");
    }
}

/// Xvfb refuses clients while it starts anew, after its last one has left.
#[test]
#[cfg(target_os = "linux")]
fn a_display_that_refuses_is_asked_again() {
    use std::os::unix::net::UnixListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    if !backends().iter().any(|backend| backend == "webkit") {
        return;
    }
    // A display that refuses everyone.
    let sockets = Path::new("/tmp/.X11-unix");
    std::fs::create_dir_all(sockets).expect("the folder of displays");
    let display = 4000 + std::process::id() % 1000;
    let socket = sockets.join(format!("X{display}"));
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket).expect("a display");
    let asked = Arc::new(AtomicUsize::new(0));
    let counter = asked.clone();
    std::thread::spawn(move || {
        for client in listener.incoming() {
            drop(client);
            counter.fetch_add(1, Ordering::Relaxed);
        }
    });

    let pages = Pages::new();
    let page = pages.add("page.html", "<p>Hello");
    let output = Command::new(env!("CARGO_BIN_EXE_wkhtmltopdf"))
        .args(["--backend", "webkit"])
        .args([&page, &pages.output("out.pdf")])
        .env("DISPLAY", format!(":{display}"))
        .env("GDK_BACKEND", "x11")
        .output()
        .expect("run wkhtmltopdf");
    std::fs::remove_file(&socket).expect("remove the display");
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && error.contains("no display"),
        "{error}"
    );
    // Once or twice for each try.
    let asked = asked.load(Ordering::Relaxed);
    assert!(asked > 4, "asked {asked} times");
}

/// A page that uses files in two folders, `assets` and `secret`, in all the ways
/// that show on paper.  What comes from a folder has its name in it.
struct LocalSite {
    pages: Pages,
    page: PathBuf,
}

impl LocalSite {
    fn new() -> Self {
        let pages = Pages::new();
        let mut body = "<p>Page</p>".to_string();
        for folder in ["assets", "secret"] {
            std::fs::create_dir(pages.output(folder)).expect("a folder");
            let style = format!("#{folder}::after {{ content: '{folder}-style' }}");
            let script = format!("document.write('{folder}-script')");
            let picture = "<svg xmlns='http://www.w3.org/2000/svg' width='50' height='50'>\
                           <rect width='50' height='50' fill='#0f0'/></svg>";
            for (name, content) in [
                ("style.css", style.as_str()),
                ("script.js", &script),
                ("picture.svg", picture),
            ] {
                std::fs::write(pages.output(folder).join(name), content).expect("write a file");
            }
            pages.add(&format!("{folder}/frame.html"), &format!("{folder}-frame"));
            pages.add(
                &format!("{folder}/object.html"),
                &format!("{folder}-object"),
            );
            // Browsers can give it a process of its own.
            pages.add(&format!("{folder}/box.html"), &format!("{folder}-box"));
            body += &format!(
                "<img style='display:block' src='{folder}/picture.svg'>\
                 <link rel=stylesheet href='{folder}/style.css'><p id={folder}></p>\
                 <script src='{folder}/script.js'></script>\
                 <iframe height=40 src='{folder}/frame.html'></iframe>\
                 <object height=40 data='{folder}/object.html'></object>\
                 <iframe height=40 sandbox src='{folder}/box.html'></iframe>"
            );
        }
        let page = pages.add("page.html", &body);
        Self { pages, page }
    }

    /// Convert the page, and check that it got these folders and no others.
    fn assert_uses(&self, backend: &str, args: &[&str], folders: &[&str]) {
        println!("{backend} {args:?}");
        let args = [&["--backend", backend], args].concat();
        let out = self.pages.output("out.pdf");
        let doc = pdf(&args, &[&self.page, &out]);
        let words = text(&doc, 1);
        assert!(words.contains("Page"), "{words}");
        for folder in ["assets", "secret"] {
            for part in ["style", "script", "frame", "object", "box"] {
                assert_eq!(
                    words.contains(&format!("{folder}-{part}")),
                    folders.contains(&folder),
                    "{folder}-{part} in {words}"
                );
            }
        }

        // The pictures come before everything else of their folder.
        let picture = png(&args, &[&self.page, &self.pages.output("out.png")]);
        let green = picture
            .pixels()
            .filter(|pixel| is_near(pixel, [0, 255, 0]))
            .count();
        assert_eq!(green, folders.len() * 50 * 50);
    }
}

#[test]
fn a_page_gets_the_local_files_it_is_allowed() {
    let site = LocalSite::new();
    let assets = site.pages.output("assets");
    let assets = assets.to_str().expect("UTF-8");
    // The same folder by another name.
    let roundabout = format!("{assets}/../assets/");
    let (block, open) = ("--disable-local-file-access", "--enable-local-file-access");
    let cases: &[(&[&str], &[&str])] = &[
        (&[], &["assets", "secret"]),
        (&[block], &[]),
        (&[block, "--allow", assets], &["assets"]),
        (&["--allow", &roundabout], &["assets"]),
        (&["--allow", assets, open], &["assets", "secret"]),
        (&["--allow", "no-such-folder"], &[]),
    ];
    for backend in backends() {
        for (args, folders) in cases {
            site.assert_uses(&backend, args, folders);
        }
    }
}

#[test]
#[cfg(unix)]
fn a_page_behind_a_link_gets_the_local_files_it_is_allowed() {
    let mut site = LocalSite::new();
    let link = site.pages.output("link");
    let folder = site.page.parent().expect("a folder").to_owned();
    std::os::unix::fs::symlink(&folder, &link).expect("a link");
    site.page = link.join("page.html");
    for backend in backends() {
        for folder in [&folder, &link] {
            let assets = folder.join("assets");
            let assets = assets.to_str().expect("UTF-8");
            site.assert_uses(&backend, &["--allow", assets], &["assets"]);
        }
        let all = folder.to_str().expect("UTF-8");
        site.assert_uses(&backend, &["--allow", all], &["assets", "secret"]);
    }
}

#[test]
fn allowed_files_may_have_any_name() {
    const NAME: &str = "a (b)+[c] {d} 100% $1^ #é";
    let pages = Pages::new();
    let folder = pages.output(NAME).join(NAME);
    std::fs::create_dir_all(&folder).expect("a folder");
    let picture = "<svg xmlns='http://www.w3.org/2000/svg' width='50' height='50'>\
                   <rect width='50' height='50' fill='#0f0'/></svg>";
    std::fs::write(folder.join("picture.svg"), picture).expect("write a picture");
    let page = pages.add(
        &format!("{NAME}/{NAME}.html"),
        "<img width=50 height=50 src='a%20(b)+[c]%20{d}%20100%25%20$1^%20%23é/picture.svg'>",
    );
    for backend in backends() {
        for (is_allowed, colour) in [(true, [0, 255, 0]), (false, [255, 255, 255])] {
            println!("{backend} {is_allowed}");
            let folder = folder.to_str().expect("UTF-8");
            let allowed = if is_allowed { folder } else { "." };
            let args = ["--backend", &backend, "--allow", allowed];
            let picture = png(&args, &[&page, &pages.output("out.png")]);
            let pixel = picture.get_pixel(40, 40);
            assert!(is_near(pixel, colour), "{pixel:?}");
        }
    }
}

#[test]
fn a_page_cannot_go_to_a_blocked_file() {
    let ways = [
        "<script>location = 'secret.html'</script>",
        "<meta http-equiv=refresh content='0; url=secret.html'>",
        "<script>onload = () => { location = 'secret.html' }</script>",
    ];
    for backend in backends() {
        for way in ways {
            println!("{backend} {way}");
            let pages = Pages::new();
            pages.add("secret.html", "<p>Secret</p>");
            let page = pages.add("page.html", &format!("<p>Hello</p>{way}"));
            let out = pages.output("out.pdf");
            let words = |delay: &str, args: &[&str]| {
                let delay = ["--backend", &backend, "--javascript-delay", delay];
                text(&pdf(&[&delay, args].concat(), &[&page, &out]), 1)
            };
            // Nothing tells how long it takes to go there.
            let delay = ["500", "2000", "8000"]
                .into_iter()
                .find(|delay| words(delay, &[]) == "Secret")
                .expect("the page goes to the file");
            let words = words(delay, &["--disable-local-file-access"]);
            assert!(!words.contains("Secret"), "{words}");
        }
    }
}

#[test]
fn scripts_cannot_read_blocked_files() {
    let body = "<p id=p>Nothing</p><script>\
                const request = new XMLHttpRequest();\
                request.onload = () => { p.textContent = request.responseText };\
                request.open('GET', 'secret.txt');\
                request.send();</script>";
    for backend in backends() {
        let pages = Pages::new();
        std::fs::write(pages.output("secret.txt"), "Secret").expect("write a file");
        let page = pages.add("page.html", body);
        let args = ["--backend", &backend, "--disable-local-file-access"];
        let doc = pdf(&args, &[&page, &pages.output("out.pdf")]);
        assert_eq!(text(&doc, 1), "Nothing", "{backend}");
    }
}

#[test]
fn blocked_files_are_named() {
    // WebKitGTK does not say what it blocks.
    let is_silent = |name: &str| name == "webkit" && cfg!(target_os = "linux");
    for backend in backends().iter().filter(|name| !is_silent(name)) {
        let pages = Pages::new();
        let page = pages.add("page.html", "<img src='secret.png'>");
        for (binary, out) in [
            (env!("CARGO_BIN_EXE_wkhtmltopdf"), "out.pdf"),
            (env!("CARGO_BIN_EXE_wkhtmltoimage"), "out.png"),
        ] {
            let args = ["--backend", backend, "--disable-local-file-access"];
            let files: [&Path; 2] = [&page, &pages.output(out)];
            let named = |output: Output| {
                let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
                let mut lines = stderr.lines();
                lines.any(|line| {
                    line.starts_with("Warning: Blocked access to file ")
                        && line.ends_with("secret.png")
                })
            };
            assert!(named(succeed(binary, &args, &files)), "{backend} {out}");
            let args = [&args[..], &["--quiet"]].concat();
            assert!(!named(succeed(binary, &args, &files)), "{backend} {out}");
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
fn the_output_file_names_the_format_of_a_picture() {
    use image::ImageFormat::{Bmp, Jpeg, Png};
    let binary = env!("CARGO_BIN_EXE_wkhtmltoimage");
    // The bottom has no colour of its own, which is white in every format.
    let body = "<div style='height:200px;background:#f00'></div><div style='height:200px'></div>";
    let check = |picture: &[u8], format, what: &str| {
        assert_eq!(image::guess_format(picture).ok(), Some(format), "{what}");
        let picture = image::load_from_memory(picture).expect("an image");
        let picture = picture.to_rgb8();
        for (y, expected) in [(100, [255, 0, 0]), (300, [255, 255, 255])] {
            let colour = picture.get_pixel(100, y);
            assert!(is_near(colour, expected), "{what}: {colour:?}");
        }
    };
    for backend in backends() {
        let pages = Pages::new();
        let page = pages.add("page.html", body);
        let args = ["--backend", &backend];
        for (name, format) in [
            ("out.png", Png),
            ("out.jpg", Jpeg),
            ("OUT.JPEG", Jpeg),
            ("out.bmp", Bmp),
        ] {
            let out = pages.output(name);
            succeed(binary, &args, &[&page, &out]);
            let picture = std::fs::read(&out).expect("read it");
            check(&picture, format, &format!("{backend} {name}"));
        }

        let out = pages.output("out.svg");
        succeed(binary, &args, &[&page, &out]);
        let svg = std::fs::read_to_string(&out).expect("text");
        assert!(svg.contains("<svg "), "{backend}");

        // The option wins over the name.
        let out = pages.output("named.png");
        succeed(
            binary,
            &[&args[..], &["-f", "jpg"]].concat(),
            &[&page, &out],
        );
        let picture = std::fs::read(&out).expect("read it");
        check(&picture, Jpeg, &backend);

        let (output, picture) = pipe(binary, &[&args[..], &["-", "-"]].concat(), body);
        assert!(output.status.success(), "{backend}");
        check(&picture, Jpeg, &format!("{backend} stdout"));
    }
}

#[test]
fn an_unknown_format_of_a_picture_is_an_error() {
    for backend in backends() {
        let pages = Pages::new();
        let page = pages.add("page.html", "<p>Hello</p>");
        for name in ["out", "out.gif"] {
            let out = pages.output(name);
            let binary = env!("CARGO_BIN_EXE_wkhtmltoimage");
            let output = run(binary, &["--backend", &backend], &[&page, &out]);
            assert_eq!(output.status.code(), Some(1), "{backend} {name}");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(stderr.contains("image format"), "{backend}: {stderr}");
            assert!(!out.exists(), "{backend} {name}");
        }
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
    fn dialogs_are_answered() {
        let body = "<p id=p></p><script>alert('Hello');\
                    p.textContent = confirm('Sure?') + prompt('Name?', 'Me')</script>";
        assert_eq!(text(&qt_pdf(&[], body), 1), "trueMe");
    }
}
