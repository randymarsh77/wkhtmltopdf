# wkhtmltopdf and wkhtmltoimage

> **Project status: Active** — This project has been rewritten in Rust.

`wkhtmltopdf` and `wkhtmltoimage` are command-line tools that render HTML into
PDF and various image formats.  A browser engine renders the pages; see
[Rendering engines](#rendering-engines).

This repository contains a complete Rust reimplementation of the original
`wkhtmltopdf` / `wkhtmltoimage` tooling.  The C FFI layer (`libwkhtmltox`) is
also re-exported so that existing applications that link against the original
shared library can continue to work without source changes.

---

## Architecture

The workspace is organised into focused crates under the `crates/` directory:

| Crate | Description |
|---|---|
| `settings` (`wkhtmltopdf-settings`) | Strongly-typed settings structs and enums for every PDF and image option. |
| `core` (`wkhtmltopdf-core`) | `Renderer` trait, the rendering engines, shared error types. |
| `pdf` (`wkhtmltopdf-pdf`) | `PdfConverter` — multi-page PDF pipeline: margins, headers/footers, TOC, PDF/A, metadata. |
| `image` (`wkhtmltopdf-image`) | `ImageConverter` — PNG/JPEG/BMP/SVG capture with crop, resize, and DPI support. |
| `ffi` (`wkhtmltox`) | `cdylib` that re-exports the original `libwkhtmltox` C ABI using the Rust implementation. |
| `cli` | Two binaries: `wkhtmltopdf` and `wkhtmltoimage` (Clap 4 derive-style CLIs). |
| `diff` (`wkhtmltopdf-diff`) | Perceptual image diffing and PDF structural diffing for regression testing. |
| `tests` | Integration and visual-regression test harness. |

### Key design choices

* **A browser engine** renders the pages, chosen with `--backend`.
* **`lopdf`** joins the documents of several inputs.
* **`printpdf`** and **`ureq`** make up the `printpdf` backend, which needs no
  browser engine and supports little CSS and no JavaScript.
* **`image` crate** handles image encode/decode and transforms.
* All settings are serialisable (`serde`) so they can be embedded in larger
  application configurations.

### Rendering engines

| `--backend` | Engine | Available |
|---|---|---|
| `webkit` | The system's WebKit: WebKit.framework or WebKitGTK | macOS; Linux when built with WebKitGTK installed. Needs a display (`xvfb-run` will do). The default. |
| `qt` | Qt WebEngine | Builds with the `qt-webkit` feature, where it is the default. Needs no display. |
| `chrome` | An installed Chrome or Chromium | Everywhere; set `CHROME_PATH` if it is not found. |
| `printpdf` | None, pure Rust | Everywhere, PDF only. |

No backend follows every option yet.  Each reports the ones it was given and
does not follow, on stderr (`--quiet` turns that off).  Both binaries know every
option of the original: `--help` lists the common ones, and `--extended-help` all.

The browser engines print a page as large as the original does.  A CSS pixel is
0.6 points on paper, and a page that is too wide then is shrunk to fit, down to
0.375 points.  `--disable-smart-shrinking` makes it 0.75 points always, which is
the size that CSS gives it, so that `100mm` in a style sheet is 100 mm on paper.
`--zoom` multiplies either.

Qt WebEngine is Chromium, which does not run as root with its sandbox.  In a
container that runs as root, set `QTWEBENGINE_DISABLE_SANDBOX=1` if you trust
the pages you convert.

### Cookies, passwords and forms

`--cookie`, `--custom-header`, `--username`, `--password`, `--post` and `--post-file`
work as in the original with the browser engines.  A password that the server refuses
is an error, and so is a page that wants one when none is given.

**These go to fewer servers than with the original**, which sends cookies and passwords
to everybody whose picture or script is on the page.  Here they go to:

* the host of the page,
* the hosts below it, such as `files.example.com` for a page of `example.com`; a page of
  `www.example.com` counts as one of `example.com`,
* for a local page, the hosts that are named in its HTML.

`--custom-header-propagation` sends the headers with everything, whoever it is from.

| What does not work | Where |
|---|---|
| `--custom-header-propagation` | `webkit` |
| `--cookie` for what a local page loads from a server | `webkit` of macOS 27 and WebKitGTK 2.54; macOS 26 and WebKitGTK 2.52 send them |
| `--username` and `--password` for what a local page loads from a server | everywhere, as far as tried |
| `--custom-header` together with `--post` or `--post-file` | `webkit` on Linux |

The last one is an error, and the others are a warning.

A page is posted to once.  When a later input links to a name in it that its HTML does
not show, that link is missing, with a warning.

### Proxies

`--proxy` loads a page, what it loads, its HTML headers and footers and the style sheet
of `--user-style-sheet` through a proxy of HTTP or SOCKS 5, and `--bypass-proxy-for`
names hosts to ask without it.  A proxy that refuses the password is an error, and so is
one that wants a password when none is given.

The proxy looks up the names of hosts itself, with and without
`--proxy-hostname-lookup`.  The original looks up those of `https` pages itself when that
is not given.

| What is not as in the original | Where |
|---|---|
| A proxy of SOCKS with a username and a password is an error | `chrome`, `qt` |
| `--bypass-proxy-for` has no effect, with a warning | `qt` |
| `--bypass-proxy-for example.com` is for `www.example.com` too | `webkit` |
| What is on `localhost` never comes through the proxy | `webkit` on macOS, `qt` |
| Pages of `http` need a proxy that allows `CONNECT` to their port, which many allow for `https` only | `webkit` on macOS |
| `--proxy` needs macOS 14 | `webkit` on macOS |
| It can take a minute to say that a proxy refuses the password, in a program built with an SDK older than that of macOS 15 | `webkit` on macOS |
| A local page is printed without its pictures when the proxy wants a password and none is given, and each is named as one that did not load | `chrome`, `qt` |

`chrome` and `qt` ask a proxy with a password for `http://wkhtmltopdf.invalid/` before
they load a page that does not come through it itself, such as a local one.  No such
server can exist.  It makes the engine log in, which it does not do for pictures.

Without `--proxy` the engines use the one of the system, if it has one.

### Pages that do not load

As in the original, a page that a server answers with an error, such as 404, counts as
an error in two ways:

| What the server sent | The document | The exit code |
|---|---|---|
| The error and a page that says so | has that page | 1 |
| The error and nothing else, or no answer | is what `--load-error-handling` says | 1 |

`--load-error-handling` works with the browser engines, also for HTML headers and
footers: `abort`, the default, writes no document, `skip` leaves the page out, and
`ignore` has an empty one in its place.  It is the same for a local file that is not
there, a server that wants another password, and a page whose end does not come.
`webkit` on Linux misses the last when the server did not say how long the page is.

The last line on stderr is that of the original, such as
`Exit with code 1 due to network error: ContentNotFoundError`, and
`wkhtmltopdf_http_error_code` gives its number, 1203.  They say `UnknownNetworkError`
and 1099 when no server answered, where the original can tell more.

What a page loads, such as pictures, style sheets, scripts, fonts and frames, can be
missing too.  There is a document in any case, and as in the original the rest depends on
the URL:

| What does not load | What is said | The exit code |
|---|---|---|
| A URL that ends in `css`, `js`, `svg`, `png`, `jpg`, `jpeg` or `gif` | a warning | 0 |
| The same with `--load-media-error-handling abort` | an error | 1 |
| Any other URL, such as `picture.php`, `lib.min.js`, a font or a frame | an error | 1 |

Pictures and frames with `loading=lazy` are loaded like all others, and the page waits for
them.  For `webkit` that takes macOS 13.3 or WebKitGTK 2.42; with older ones, those further
down are missing.

The engines do not all know what fails:

| What is not as in the original | Where |
|---|---|
| Pictures and fonts that a local style sheet uses are missing without a word, and so are local files that scripts ask for | `webkit` on macOS |
| The same for a style sheet from another server than the page, and for every style sheet from a server before Qt 6.5 | `qt` |
| A picture that is broken can count as one that is missing, and a script from another server that the page may not use does | `qt` |
| What the engine itself does not let the page use, such as a font that the server has for its own pages only, is missing without a word | everywhere |
| Files that `--disable-local-file-access` blocks are a warning, and the exit code stays 0 | everywhere; `webkit` on Linux does not say what it blocks |

### Scripts

Once a page has loaded, the browser engines do the following in this order, as the
original does:

1. They run the scripts of `--run-script` in it.  `webkit` and `chrome` report those
   that fail.
2. They wait until the page sets `window.status` to the text of `--window-status`,
   for as long as that takes.
3. They wait for the time of `--javascript-delay`, which is 200 ms if not given.

Headers, footers and the table of contents only get the last step.  With
`--disable-javascript`, no scripts run at all, and only the last step is left.

Animations run until then, and the document shows how far they came.  If a chart is
drawn only in part, or something has not faded in yet, give it more time with
`--javascript-delay`.

### Appearance

These work with the browser engines, also for HTML headers and footers and the table of
contents:

* `--encoding` is for pages that do not say their encoding.  Without it, `webkit` reads
  them as Latin-1, as the original does.  `chrome` and `qt` guess first, and use what
  you give when they find nothing: that is so for UTF-8 from a server.
* `--minimum-font-size` is in CSS pixels.
* `--no-background` leaves out the backgrounds of a PDF.
* `--no-images` loads no pictures.  As in the original, nothing is in their place but
  the room that the page gives them.
* `--user-style-sheet` adds a style sheet to every page and its frames, from a file or a
  URL.  What a page says itself wins over it, except over what is `!important`.

What cannot be followed, such as an encoding that does not exist or a style sheet that
cannot be read, is a warning.  The original says nothing.

| What does not work | Where |
|---|---|
| `--no-images` for CSS backgrounds in a `data:` URL | `webkit`, `qt` |
| `--no-images` in a picture, where Chrome is the small `chrome-headless-shell` | `chrome` |
| `--user-style-sheet` with `--disable-javascript`, when it hides all backgrounds with `!important`: then links and headings are missing in the PDF | `webkit` on Linux |

### Headers and footers

`--header-left`, `--footer-html` and the others work as in the original with the
browser engines, and so do the names in brackets, such as `[page]`, `[toPage]`,
`[title]`, `[date]` and `[section]`.  An HTML header or footer gets them in the query of its
URL, for its scripts.

* As in the original, a new section does not end the subsection: `[subsection]`
  stays what it was until the next one starts.
* Without `--margin-top`, an HTML header gets as much room as it needs, and the
  same goes for `--margin-bottom` and a footer.  The original often leaves too
  little.
* An HTML header with scripts is printed anew for each page, and one without scripts
  once.  Up to eight are open at the same time, so that `--javascript-delay` counts
  once for every eight.

`printpdf` replaces only `[page]`, `[toPage]`, `[title]`, `[date]` and `[url]`.

### Outline

As in the original, the PDF has an outline of the headings of its pages, unless
`--no-outline` is given.  `--outline-depth`, `--exclude-from-outline` and
`--dump-outline` work as well, all of them with every backend.

* Headings that cannot be seen are left out.  Those that are clipped away, as
  pages do it for screen readers, are among them, which the original lists.
* So are headings with a CSS `filter`, which the engines print as a picture.
* After an input with several pages and `--exclude-from-outline`, the original
  gives wrong page numbers in the file of `--dump-outline`, and the wrong
  `[section]`.  Here they are right.

### Table of contents

`toc` works as in the original with the browser engines: the headings with their
page numbers, links to them, and links back from the headings.  So do its options,
such as `--toc-header-text` and `--disable-dotted-lines`.  `--toc-depth`, which the
original does not have, leaves out headings below a level.

`--xsl-style-sheet` takes a style sheet of your own.  `--dump-default-toc-xsl`
writes the one to start from, which is that of the original.  Most of what works
there works here as well:

* The instructions `apply-templates`, `attribute`, `call-template`, `choose`,
  `comment`, `copy`, `copy-of`, `element`, `for-each`, `if`, `message`, `sequence`,
  `sort`, `text`, `value-of` and `variable`, with modes, priorities and parameters.
* XPath 1.0, and of 2.0 `if`, `for`, sequences and the functions for text, but not
  those with regular expressions or dates.
* Everything else, such as `xsl:number`, `xsl:import` or `format-number()`, is an
  error that names it.  The original does not know these three either, and prints an
  empty page.

`printpdf` has a table of contents without page numbers, and only its own style.

### Masks and gradients

With `webkit` on macOS, CSS masks and gradients that are partly transparent look as on
the screen, in Preview and in other viewers.  These do not yet: conic gradients are
missing, and gradients in an SVG or a `border-image` are opaque.  In a frame with a page
from elsewhere, which every other local file is, masks are black and gradients opaque.

As on the screen, an element whose mask is a picture in another local file is not shown:
browsers do not load those.  A `data:` URL works.

### Links

As in the original, links work in the PDF with the browser engines, to other
documents and within the page.  Those with a CSS `filter` are missing, because the
engines print them as a picture.  With `webkit`, these are missing as well:

* on Linux those in frames, and on macOS as well when something on the page has a
  blend mode,
* those in a shadow tree, in the same cases,
* those that have both a background and an `outline`, in the same cases as the
  first.  With `--no-background`, an `outline` is enough for that.

A link from one input to another one leads to its page in the PDF, as in the
original, and to the right place on it if the link has a name after a `#`.  A name
that is not there has no link.  An input is loaded and printed a second time when
another one links to a name in it that its HTML does not show: when a script makes
the link, or when a page from the network links back to an earlier input.

`--disable-internal-links` leaves out the links within the PDF, and
`--disable-external-links` the others.  Both are for the links of the pages and not
for those in headers, footers and the table of contents.

### Local files

A local page can use every file that you can read: pictures, style sheets, other
pages in frames.  This differs from the original, which blocks them by default.
**When you convert HTML from others, block them:**

* `--disable-local-file-access` blocks every local file but the page itself.
* `--allow <path>` allows a file, or a folder with all that is in it, and blocks
  the others.  It can be given more than once.
* `--enable-local-file-access` allows every file, also with `--allow`.

`chrome` and `qt` name the files that they block, on stderr.  `webkit` names them on
macOS, except for those that style sheets and scripts ask for, and on Linux it cannot.
`webkit` also follows a symbolic link in an allowed folder to a file outside of it,
which `chrome`, `qt` and the original do not.

With `qt`, the scripts of a local page can also read the files that it can use,
and can send them to a server.  With `webkit` and `chrome` they cannot.

---

## System dependencies

### Linux (Debian / Ubuntu)

```bash
# Rust toolchain
curl https://sh.rustup.rs -sSf | sh

# WebKitGTK, for the webkit backend
sudo apt-get install -y pkg-config libwebkit2gtk-4.1-dev libgtk-3-dev

# Or Qt 6 WebEngine, for the qt backend
sudo apt-get install -y qt6-webengine-dev qt6-base-dev libgl-dev

# Optional: fonts for full Unicode / CJK support
sudo apt-get install -y fonts-noto fonts-noto-cjk
```

### macOS

```bash
# Rust toolchain
curl https://sh.rustup.rs -sSf | sh

# The webkit backend uses the WebKit that comes with macOS.
# Qt 6, only for builds with the qt-webkit feature (not tested on macOS yet)
brew install qt

# Optional: additional fonts
brew install --cask font-noto-sans
```

### Windows

1. Install the [Rust toolchain](https://rustup.rs/).
2. Install Chrome and convert with `--backend chrome`.  Windows has no WebKit
   for the default backend to use.

---

## Building

```bash
# Clone the repository
git clone https://github.com/randymarsh77/wkhtmltopdf.git
cd wkhtmltopdf

# Build all workspace crates (debug)
cargo build

# Build with the Qt WebEngine rendering backend
cargo build --features qt-webkit

# Build release binaries
cargo build --release
```

The compiled binaries are placed in `target/release/`:

* `target/release/wkhtmltopdf`
* `target/release/wkhtmltoimage`

### Building the C FFI library

```bash
cargo build --release -p wkhtmltox
# Produces target/release/libwkhtmltox.so (Linux) / .dylib (macOS) / .dll (Windows)
```

It works with the original headers in `src/lib`.  Choose the engine with the
global setting `backend`, which takes the names in the table above:

```c
wkhtmltopdf_set_global_setting(settings, "backend", "webkit");
```

Without it the library uses `qt` in builds with the `qt-webkit` feature, and
`printpdf` in others, which takes no pictures.

---

## Usage

### wkhtmltopdf

```bash
# Convert a URL to PDF
wkhtmltopdf https://example.com output.pdf

# Convert a local HTML file
wkhtmltopdf page.html output.pdf

# Read the page from stdin and write the PDF to stdout
generate-page | wkhtmltopdf - - > output.pdf

# With header, footer, and margins
wkhtmltopdf \
  --header-left "[title]" \
  --footer-right "[page] / [toPage]" \
  --margin-top 20mm \
  page.html output.pdf

# A cover without the header of the other pages, and one page larger than the others
wkhtmltopdf --header-left "[page]" \
  cover cover.html chapter1.html chapter2.html --zoom 1.5 book.pdf

# A table of contents after the cover
wkhtmltopdf cover cover.html toc page.html output.pdf

# The name of the page and its number at the top
wkhtmltopdf --default-header page.html output.pdf

# Several documents, each on a line of stdin, and all of them in landscape format
wkhtmltopdf --orientation Landscape --read-args-from-stdin <<'LINES'
--title 'The first' a.html a.pdf
--title 'The second' b.html b.pdf
LINES
```

A document consists of one or more objects: `page <input file>`, where `page` can
be left out, `cover <input file>` and `toc`.  As in the original, options before
the first object are for all of them, and those after an object for that object
only.  Options for the whole document, such as `--margin-top`, can also be after
an object, which the original refuses.  The output file is always the last
argument.  `--toc` is short for `toc` before all other objects.

With `--read-args-from-stdin`, each line of stdin is added to the arguments that
are given, and makes a document.  Quotes and backslashes work in them as in a
shell, so a path of Windows needs two backslashes for one.  The first document
that fails ends the program.

The exit code is 0 when all documents are written and all pages have loaded, and 1
otherwise.

### wkhtmltoimage

```bash
# Capture a page as PNG
wkhtmltoimage https://example.com screenshot.png

# Capture a page as JPEG, laid out for a width of 1280 px.  The extension of the
# output file names the format: .png, .jpg, .jpeg, .bmp or .svg.
wkhtmltoimage --width 1280 page.html screenshot.jpg

# Name the format, for example to write a PNG to stdout, which gets a JPEG otherwise
wkhtmltoimage --format png page.html - > screenshot.png

# Crop a region
wkhtmltoimage --crop-x 10 --crop-y 10 --crop-w 800 --crop-h 600 page.html out.png
```

### GitHub Action

The action in `action/` converts a page in a workflow, with Qt WebEngine.  It
builds its image from source in each job, which takes about five minutes.

```yaml
- uses: randymarsh77/wkhtmltopdf/action@master
  with:
    input: page.html        # or a URL
    output: page.pdf        # page.png, .jpg, .bmp or .svg for an image
    args: --orientation Landscape --title "My report"
```

`docker build -t wkhtmltopdf .` builds the same image to use elsewhere.

---

## Running the tests

```bash
# Unit and integration tests
cargo test

# Conversions with the engines you name (they have to be there)
WKHTMLTOPDF_TEST_BACKENDS=webkit,chrome cargo test -p wkhtmltopdf-cli --test convert

# Visual regression tests only (the references hold for CI's fonts)
VISUAL_REGRESSION=true cargo test -p wkhtmltopdf-tests --features qt-webkit visual_regression

# Force regeneration of all reference images
VISUAL_REGRESSION=true VISUAL_UPDATE_REFS=true cargo test -p wkhtmltopdf-tests --features qt-webkit visual_regression
```

### Visual regression test suite

The visual regression suite lives in `crates/tests/tests/visual_regression.rs`.
It covers 15 HTML fixtures (simple layout, styled content, headings, tables,
images, flexbox, CSS grid, print-media queries, page breaks, headers/footers,
multi-page documents, TOC, JavaScript-rendered content, Unicode/RTL text, and
edge cases).

How it works:

1. Each HTML fixture under `crates/tests/fixtures/` is rendered to PNG by
   `ImageConverter`.
2. When `VISUAL_UPDATE_REFS=true` the PNG is saved as the reference image in `crates/tests/fixtures/references/`.
3. Otherwise the new PNG is compared pixel-by-pixel against the stored
   reference using the `wkhtmltopdf-diff` crate.
4. The test fails if the diff percentage exceeds the threshold set by
   `VISUAL_DIFF_THRESHOLD` (default `5.0`%).
5. An annotated diff image is always written to the output directory
   (`VISUAL_REGRESSION_OUTPUT_DIR`) so failing pixels can be inspected as CI
   artefacts.
6. Without `VISUAL_REGRESSION=true` the suite does nothing.  The references
   hold for the engine and fonts of the workflow that compares them,
   `.github/workflows/visual-regression.yml`, which can also regenerate them.

Environment variables:

| Variable | Default | Description |
|---|---|---|
| `VISUAL_REGRESSION` | `false` | Set to `true` to run the comparison at all. |
| `VISUAL_UPDATE_REFS` | `false` | Set to `true` to regenerate all reference images. |
| `VISUAL_DIFF_THRESHOLD` | `5.0` | Maximum allowed diff percentage before a test fails. |
| `VISUAL_REGRESSION_OUTPUT_DIR` | `$CARGO_TARGET_TMPDIR/visual_regression_diffs` | Where diff PNG images are written. |
| `VISUAL_REGRESSION_REFS_DIR` | `crates/tests/fixtures/references` | Where reference PNG images are stored. |

---

## License

Licensed under the GNU Lesser General Public License v3.0 — see [LICENSE](LICENSE) for details.
