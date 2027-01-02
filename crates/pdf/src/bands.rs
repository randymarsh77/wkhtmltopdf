//! Headers and footers for the PDFs of the browser engines.
//!
//! An engine prints them as pages of their own, which are then put on the pages
//! of the document.  Those with text are all in one print, on paper of the same
//! size.  An HTML document is printed for each page, because it gets the page
//! number and the others in the query of its URL, for its scripts.  As in the
//! original, the engine loads many of them at the same time: each waits for its
//! scripts, and that takes much longer than printing it.

use std::fmt::Write;

use lopdf::{Document, ObjectId};
use percent_encoding::{utf8_percent_encode, AsciiSet, CONTROLS};
use wkhtmltopdf_core::io::{temporary_page, PageSource};
use wkhtmltopdf_core::renderer::{HtmlInput, PrintedPage};
use wkhtmltopdf_core::{ConvertError, PageGeometry};
use wkhtmltopdf_settings::{HeaderFooter, LoadPage, PdfObject, Web};

use crate::dates::Now;
use crate::outline::SECTION_LEVELS;
use crate::stamp::{put_on_page, Sheet, Stamp};
use crate::{beside_page, Find, PdfConverter};

/// How much higher the margin is than the HTML in it, when the original chooses
/// the margin.  What is left stays free at the edge of the paper.
const ROOM: f64 = 4.0 / 3.0;

/// Some room between the end of a page of ours and the end of the paper, in
/// millimetres.  No rounding then starts another page.
const REST: f64 = 1.0;

/// The names of the headings that a page belongs to.
const SECTIONS: [&str; SECTION_LEVELS] = ["section", "subsection", "subsubsection"];

/// What the original leaves alone in the values of a query.
const NOT_IN_A_QUERY: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'&')
    .add(b'<')
    .add(b'=')
    .add(b'>')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}');

/// What came of an object.
pub(crate) struct Printed<'a> {
    pub(crate) object: &'a PdfObject,
    pub(crate) title: String,
    pub(crate) pages: usize,
}

/// The header and the footer of an object, as far as they are HTML documents.
pub(crate) struct HtmlBands([Option<HtmlBand>; 2]);

struct HtmlBand {
    source: PageSource,
    /// It is the same on every page.
    is_constant: bool,
    /// It was printed once already, to measure it, and that is enough.
    printed: Option<PrintedPage>,
}

/// Whether there is text or a line.
fn has_text(band: &HeaderFooter) -> bool {
    band.left.is_some() || band.center.is_some() || band.right.is_some() || band.line
}

pub(crate) fn has_band(band: &HeaderFooter) -> bool {
    has_text(band) || band.html_url.is_some()
}

/// Whether the text of a band names the section.
pub(crate) fn wants_section(band: &HeaderFooter) -> bool {
    let texts = [&band.left, &band.center, &band.right];
    texts.into_iter().flatten().any(|text| {
        let text = text.to_ascii_lowercase();
        SECTIONS
            .iter()
            .any(|name| text.contains(&format!("[{name}]")))
    })
}

impl HtmlBands {
    pub(crate) fn open(object: &PdfObject) -> Result<Self, ConvertError> {
        let open = |band: &HeaderFooter, option: &str| {
            let Some(url) = &band.html_url else {
                return Ok(None);
            };
            // As in the original, which people know this message from.
            let path = url.split('?').next().unwrap_or_default();
            if path.contains('<') || url.to_ascii_lowercase().starts_with("data:") {
                return Err(ConvertError::Render(format!(
                    "{option} should be a URL and not a string containing HTML code"
                )));
            }
            let source = PageSource::open(url)?;
            let html = source.input().path().map(std::fs::read);
            Ok(Some(HtmlBand {
                is_constant: html.is_some_and(|html| html.is_ok_and(|html| is_constant(&html))),
                source,
                printed: None,
            }))
        };
        Ok(Self([
            open(&object.header, "--header-html")?,
            open(&object.footer, "--footer-html")?,
        ]))
    }
}

/// Whether a document looks the same whatever its URL says: it has no scripts
/// and no other documents in it.  When in doubt it does not.
fn is_constant(html: &[u8]) -> bool {
    let html = html.to_ascii_lowercase();
    // UTF-16, which this does not read.
    if html.contains(&0) {
        return false;
    }
    let html = String::from_utf8_lossy(&html);
    let parts = [
        "<script",
        "<iframe",
        "<frame",
        "<object",
        "<embed",
        "javascript:",
    ];
    // An attribute such as onload.
    let has_handler = html.split("on").skip(1).any(|rest| {
        let rest = rest.trim_start_matches(|c: char| c.is_ascii_alphabetic());
        rest.trim_start().starts_with('=')
    });
    !has_handler && !parts.iter().any(|part| html.contains(part))
}

/// Headers and footers to print.  Those of objects with the same settings are printed
/// together.
#[derive(Default)]
struct Queue(Vec<(PdfObject, Vec<HtmlInput>)>);

/// Where one of a [`Queue`] is: which settings it has, and which one of those it is.
type Ticket = (usize, usize);

/// What came of a [`Queue`], by [`Ticket`].  Each is taken once.
struct PrintedBands(Vec<Vec<Option<PrintedPage>>>);

impl Queue {
    /// Add the header or footer of an object.
    fn add(&mut self, object: &PdfObject, input: HtmlInput) -> Ticket {
        let object = beside_page(object);
        let is_same =
            |(other, _): &(PdfObject, _)| other.web == object.web && other.load == object.load;
        let run = self.0.iter().position(is_same).unwrap_or_else(|| {
            self.0.push((object, Vec::new()));
            self.0.len() - 1
        });
        let inputs = &mut self.0[run].1;
        inputs.push(input);
        (run, inputs.len() - 1)
    }

    fn print(
        self,
        converter: &PdfConverter,
        geometry: &PageGeometry,
    ) -> Result<PrintedBands, ConvertError> {
        // As in the original they can be as high as the paper, and as wide as the
        // page.
        let geometry = PageGeometry {
            margin_top_mm: 0.0,
            margin_bottom_mm: 0.0,
            ..*geometry
        };
        let mut printed = Vec::new();
        for (object, inputs) in &self.0 {
            let run = converter.print_all_in_place(inputs, object, geometry)?;
            printed.push(run.into_iter().map(Some).collect());
        }
        Ok(PrintedBands(printed))
    }
}

impl PrintedBands {
    fn take(&mut self, (run, index): Ticket) -> Result<PrintedPage, ConvertError> {
        let printed = self.0.get_mut(run).and_then(|run| run.get_mut(index));
        printed.and_then(Option::take).ok_or_else(|| {
            ConvertError::Render("the engine did not print every header and footer".into())
        })
    }
}

/// A header or a footer to put on a page.
struct Wanted {
    page: usize,
    /// The index of its object.
    at: usize,
    /// 0 for the header, and 1 for the footer.
    side: usize,
    /// `None` if it is the same as one before, or as [`HtmlBand::printed`].
    ticket: Option<Ticket>,
}

fn height(printed: &PrintedPage) -> Result<f64, ConvertError> {
    let facts = printed.facts.as_ref().ok_or_else(|| {
        ConvertError::Render("the engine did not say how high the header or footer is".into())
    })?;
    Ok(facts.body_end_mm)
}

/// The names that a header or footer can use, and what they stand for.
struct Names(Vec<(String, String)>);

impl Names {
    fn get(&self, name: &str) -> Option<&str> {
        let mut pairs = self.0.iter();
        let (_, value) = pairs.find(|(known, _)| known.eq_ignore_ascii_case(name))?;
        Some(value)
    }

    /// Replace each `[name]` in a text.
    fn replace(&self, text: &str) -> String {
        let mut result = String::new();
        let mut rest = text;
        while let Some(start) = rest.find('[') {
            result += &rest[..start];
            rest = &rest[start..];
            let known = rest
                .find(']')
                .and_then(|end| Some((self.get(&rest[1..end])?, end + 1)));
            match known {
                Some((value, end)) => {
                    result += value;
                    rest = &rest[end..];
                }
                None => {
                    result.push('[');
                    rest = &rest[1..];
                }
            }
        }
        result + rest
    }

    /// The query of a URL that has them all.
    fn query(&self) -> String {
        let encode = |text| utf8_percent_encode(text, NOT_IN_A_QUERY);
        let pairs = self.0.iter();
        let pairs: Vec<String> = pairs
            .map(|(name, value)| format!("{}={}", encode(name), encode(value)))
            .collect();
        pairs.join("&")
    }
}

impl PdfConverter {
    /// The margins, with room for HTML headers and footers where the user did
    /// not give them.
    pub(crate) fn make_room(
        &self,
        geometry: PageGeometry,
        objects: &[&PdfObject],
        bands: &mut [HtmlBands],
    ) -> Result<PageGeometry, ConvertError> {
        let margin = &self.global.margin;
        let given = [margin.top.is_some(), margin.bottom.is_some()];
        let mut room = [geometry.margin_top_mm, geometry.margin_bottom_mm];
        let is_unknown = |bands: &HtmlBands| {
            let mut sides = bands.0.iter().zip(given);
            sides.any(|(band, given)| band.is_some() && !given)
        };
        if !bands.iter().any(is_unknown) {
            return Ok(geometry);
        }
        // Without names, because those are not known before the document is there.
        let mut queue = Queue::default();
        let mut tickets = Vec::new();
        for (at, (object, bands)) in objects.iter().zip(&*bands).enumerate() {
            for (side, band) in bands.0.iter().enumerate() {
                if let Some(band) = band.as_ref().filter(|_| !given[side]) {
                    let ticket = queue.add(object, band.source.input().clone());
                    tickets.push((at, side, ticket));
                }
            }
        }
        let mut printed = queue.print(self, &geometry)?;
        let mut heights = vec![[None; 2]; objects.len()];
        for (at, side, ticket) in tickets {
            let printed = printed.take(ticket)?;
            heights[at][side] = Some(height(&printed)? * ROOM);
            if let Some(band) = bands[at].0[side].as_mut().filter(|band| band.is_constant) {
                band.printed = Some(printed);
            }
        }

        for (side, room) in room.iter_mut().enumerate() {
            let mut needed: Option<f64> = None;
            for (at, object) in objects.iter().enumerate() {
                if bands[at].0[side].is_none() {
                    continue;
                }
                // The original adds the spacing to a margin that was given as
                // well, but only when it has to find out the other one.
                let height = heights[at][side].unwrap_or(*room);
                let spacing = f64::from([&object.header, &object.footer][side].spacing);
                needed = Some(needed.unwrap_or(0.0).max(height + spacing));
            }
            if let Some(needed) = needed {
                *room = needed;
            }
        }
        let [margin_top_mm, margin_bottom_mm] = room;
        Ok(PageGeometry {
            margin_top_mm,
            margin_bottom_mm,
            ..geometry
        })
    }

    /// Put the headers and footers of all objects on their pages in `doc`.
    pub(crate) fn add_bands(
        &self,
        doc: &mut Document,
        geometry: &PageGeometry,
        objects: &[Printed],
        sections: &[[&str; SECTION_LEVELS]],
        bands: &mut [HtmlBands],
    ) -> Result<(), ConvertError> {
        let failed = |e| ConvertError::Render(format!("failed to add headers and footers: {e}"));
        let points = |mm: f64| mm * 72.0 / 25.4;
        let pages: Vec<ObjectId> = doc.page_iter().collect();
        // Each with the place of its top.
        let mut stamps: Vec<Vec<(Stamp, f64)>> = pages.iter().map(|_| Vec::new()).collect();

        let texts = self.print_texts(geometry, objects, sections)?;
        if let Some((mut sheet, on_pages)) = texts {
            for (index, page) in on_pages.into_iter().enumerate() {
                let stamp = sheet.stamp(index, doc).map_err(failed)?;
                stamps[page].push((stamp, 0.0));
            }
        }

        let mut queue = Queue::default();
        let mut wanted = Vec::new();
        let mut is_known: Vec<[bool; 2]> = bands.iter().map(|_| [false; 2]).collect();
        self.each_page(objects, sections, |page, at, names| {
            let object = objects[at].object;
            for (side, band) in bands[at].0.iter().enumerate() {
                let Some(band) = band.as_ref().filter(|_| object.pages_count) else {
                    continue;
                };
                let input = band.source.input();
                let ticket = if !band.is_constant {
                    Some(queue.add(object, input.with_query(&names.query())))
                } else if band.printed.is_none() && !is_known[at][side] {
                    Some(queue.add(object, input.clone()))
                } else {
                    None
                };
                is_known[at][side] = true;
                wanted.push(Wanted {
                    page,
                    at,
                    side,
                    ticket,
                });
            }
            Ok(())
        })?;
        let mut printed = queue.print(self, geometry)?;

        // What is the same on every page, and where its top is.
        let mut constant: Vec<[Option<(Sheet, f64)>; 2]> =
            bands.iter().map(|_| [None, None]).collect();
        for Wanted {
            page,
            at,
            side,
            ticket,
        } in wanted
        {
            let (mut sheet, top) = match constant[at][side].take() {
                Some(known) => known,
                None => {
                    let band = bands[at].0[side].as_mut();
                    let printed = match (ticket, band.and_then(|band| band.printed.take())) {
                        (Some(ticket), _) => printed.take(ticket)?,
                        (None, Some(printed)) => printed,
                        (None, None) => unreachable!("it was printed before"),
                    };
                    self.page_warnings.add_new(&printed.warnings);
                    let object = objects[at].object;
                    let top = if side == 0 {
                        let spacing = f64::from(object.header.spacing);
                        geometry.margin_top_mm - spacing - height(&printed)?
                    } else {
                        let spacing = f64::from(object.footer.spacing);
                        geometry.page_height_mm - geometry.margin_bottom_mm + spacing
                    };
                    (Sheet::load(&printed).map_err(failed)?, top)
                }
            };
            let stamp = sheet.stamp(0, doc).map_err(failed)?;
            stamps[page].push((stamp, points(top)));
            let band = bands[at].0[side].as_ref();
            if band.is_some_and(|band| band.is_constant) {
                constant[at][side] = Some((sheet, top));
            }
        }

        for (page, stamps) in pages.into_iter().zip(&stamps) {
            if !stamps.is_empty() {
                let stamps: Vec<_> = stamps.iter().map(|(stamp, top)| (stamp, *top)).collect();
                put_on_page(doc, page, &stamps).map_err(failed)?;
            }
        }
        Ok(())
    }

    /// Call `visit` for each page with its index in the document, the index of
    /// its object and the names for it.  `sections` has the headings of each page.
    fn each_page(
        &self,
        objects: &[Printed],
        sections: &[[&str; SECTION_LEVELS]],
        mut visit: impl FnMut(usize, usize, &Names) -> Result<(), ConvertError>,
    ) -> Result<(), ConvertError> {
        let now = Now::new();
        let counted = |printed: &Printed| {
            if printed.object.pages_count {
                printed.pages
            } else {
                0
            }
        };
        let page_count: usize = objects.iter().map(counted).sum();
        let offset = i64::from(self.global.page_offset);
        let title = self.global.document_title.clone().unwrap_or_default();
        // As in the original, a table of contents does not name the document.
        let pages = objects.iter().filter(|p| !p.object.is_table_of_content);
        let titles = std::iter::once(&title).chain(pages.map(|printed| &printed.title));
        let document_title = titles.into_iter().find(|title| !title.is_empty());
        let document_title = document_title.cloned().unwrap_or_default();

        let mut page = 0;
        let mut number = 1;
        for (at, printed) in objects.iter().enumerate() {
            for site_page in 1..=printed.pages {
                let known = [
                    ("page", (offset + number).to_string()),
                    ("frompage", (offset + 1).to_string()),
                    ("topage", (offset + page_count as i64).to_string()),
                    ("webpage", printed.object.page.clone().unwrap_or_default()),
                    ("date", now.date.clone()),
                    ("isodate", now.iso_date.clone()),
                    ("time", now.time.clone()),
                    ("title", printed.title.clone()),
                    ("doctitle", document_title.clone()),
                    ("sitepage", site_page.to_string()),
                    ("sitepages", counted(printed).to_string()),
                ];
                let known = known.map(|(name, value)| (name.to_owned(), value));
                let headings = sections.get(page).copied().unwrap_or_default();
                let headings = SECTIONS.into_iter().zip(headings);
                let mut names = Names(known.into());
                names
                    .0
                    .extend(headings.map(|(name, heading)| (name.into(), heading.into())));
                for (name, value) in &printed.object.replacements {
                    if names.get(name).is_none() {
                        names.0.push((name.clone(), value.clone()));
                    }
                }
                visit(page, at, &names)?;
                page += 1;
                number += i64::from(printed.object.pages_count);
            }
        }
        Ok(())
    }

    /// Print what is text, and the lines.  Gives a page for each page of the
    /// document that has some, and the indices of those.
    fn print_texts(
        &self,
        geometry: &PageGeometry,
        objects: &[Printed],
        sections: &[[&str; SECTION_LEVELS]],
    ) -> Result<Option<(Sheet, Vec<usize>)>, ConvertError> {
        let mut html = text_style(geometry);
        let mut on_pages = Vec::new();
        self.each_page(objects, sections, |page, at, names| {
            let PdfObject { header, footer, .. } = objects[at].object;
            if has_text(header) || has_text(footer) {
                html += "<section>";
                add_text(&mut html, header, "header", names);
                add_text(&mut html, footer, "footer", names);
                html += "</section>\n";
                on_pages.push(page);
            }
            Ok(())
        })?;
        if on_pages.is_empty() {
            return Ok(None);
        }

        // The sizes in it are those on paper, and it is ready at once.
        let object = PdfObject {
            web: Web {
                enable_intelligent_shrinking: false,
                ..Web::default()
            },
            load: LoadPage {
                js_delay: 0,
                ..LoadPage::default()
            },
            ..PdfObject::default()
        };
        let paper = PageGeometry {
            page_width_mm: geometry.page_width_mm,
            page_height_mm: geometry.page_height_mm,
            margin_top_mm: 0.0,
            margin_right_mm: 0.0,
            margin_bottom_mm: 0.0,
            margin_left_mm: 0.0,
        };
        let file = temporary_page(&mut html.as_bytes())?;
        let printed = self.print_in_place(
            &HtmlInput::File(file.to_path_buf()),
            &object,
            paper,
            Find::default(),
        )?;
        let failed = |e: String| ConvertError::Render(format!("could not print headers: {e}"));
        let sheet = Sheet::load(&printed).map_err(|e| failed(e.to_string()))?;
        if sheet.page_count() != on_pages.len() {
            let (is, should) = (sheet.page_count(), on_pages.len());
            return Err(failed(format!("{is} pages instead of {should}")));
        }
        Ok(Some((sheet, on_pages)))
    }
}

/// The start of the document that [`PdfConverter::print_texts`] prints.
///
/// As in the original, headers grow down to the content and footers start where
/// it ends.  They have no background, and long ones overlap.
fn text_style(geometry: &PageGeometry) -> String {
    let PageGeometry {
        page_width_mm: width,
        page_height_mm: height,
        margin_top_mm: top,
        margin_right_mm: right,
        margin_bottom_mm: bottom,
        margin_left_mm: left,
    } = geometry;
    let height = height - REST;
    format!(
        "<!DOCTYPE html><meta charset=utf-8><style>\
         * {{ margin: 0; padding: 0 }}\
         section {{ position: relative; overflow: hidden; width: {width}mm; height: {height}mm }}\
         section + section {{ break-before: page }}\
         div {{ position: absolute; left: {left}mm; right: {right}mm; line-height: normal }}\
         .header {{ bottom: {}mm }}\
         .footer {{ top: {}mm }}\
         p {{ position: absolute; left: 0; right: 0; white-space: pre }}\
         .header p {{ bottom: 0 }}\
         .footer p {{ top: 0 }}\
         hr {{ position: absolute; left: 0; right: 0; border: 0; border-top: 1px solid black }}\
         </style>\n",
        height - top,
        height + REST - bottom,
    )
}

fn add_text(html: &mut String, band: &HeaderFooter, class: &str, names: &Names) {
    if !has_text(band) {
        return;
    }
    let side = if class == "header" { "bottom" } else { "top" };
    // A quote or a backslash could end the name of the font.
    let font = band.font_name.replace(['"', '\\', '\n'], "");
    let style = format!(
        "margin-{side}: {}mm; font: {}pt \"{font}\", sans-serif",
        band.spacing, band.font_size
    );
    let _ = write!(html, "<div class={class} style='{}'>", escape(&style));
    if band.line {
        *html += "<hr>";
    }
    for (align, text) in [
        ("left", &band.left),
        ("center", &band.center),
        ("right", &band.right),
    ] {
        if let Some(text) = text {
            let text = escape(&names.replace(text));
            let _ = write!(html, "<p style='text-align:{align}'>{text}</p>");
        }
    }
    *html += "</div>";
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\'', "&#39;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(pairs: &[(&str, &str)]) -> Names {
        let pairs = pairs.iter();
        Names(pairs.map(|(a, b)| (a.to_string(), b.to_string())).collect())
    }

    #[test]
    fn names_in_brackets_are_replaced() {
        let names = names(&[("page", "3"), ("title", "The [page]"), ("a b", "c")]);
        for (text, expected) in [
            ("Page [page] of [PAGE]", "Page 3 of 3"),
            // What stands for a name is not looked at again.
            ("[title]", "The [page]"),
            ("[a b][[page]] [nope] [", "c[3] [nope] ["),
            ("é[page]é", "é3é"),
        ] {
            assert_eq!(names.replace(text), expected);
        }
    }

    #[test]
    fn a_query_is_that_of_the_original() {
        let title = "A+b & c=d /é: 50% \"q\" #1";
        assert_eq!(
            names(&[("page", "3"), ("title", title)]).query(),
            // From wkhtmltopdf 0.12.6.1.
            "page=3&title=A+b%20%26%20c%3Dd%20/%C3%A9:%2050%25%20%22q%22%20%231"
        );
    }

    #[test]
    fn what_can_change_is_printed_for_each_page() {
        assert!(is_constant(b"<body><img src=a.png>Station 1<p>On time"));
        for html in [
            "<SCRIPT>1</SCRIPT>",
            "<body onload = 'subst()'>",
            "<iframe src=a.html>",
            "<\0s\0c\0r\0i\0p\0t\0",
        ] {
            assert!(!is_constant(html.as_bytes()), "{html}");
        }
    }

    #[test]
    fn objects_with_the_same_settings_are_printed_together() {
        let object = |zoom, status: &str| PdfObject {
            load: LoadPage {
                zoom,
                // That is for the page only.
                window_status: Some(status.into()),
                ..LoadPage::default()
            },
            ..PdfObject::default()
        };
        let mut queue = Queue::default();
        let input = || HtmlInput::File("a.html".into());
        let mut add = |zoom, status| queue.add(&object(zoom, status), input());
        assert_eq!(add(1.0, "a"), (0, 0));
        assert_eq!(add(2.0, "a"), (1, 0));
        assert_eq!(add(1.0, "b"), (0, 1));
    }

    #[test]
    fn sections_are_noticed() {
        let band = |text: &str| HeaderFooter {
            center: Some(text.into()),
            ..HeaderFooter::default()
        };
        assert!(wants_section(&band("In [subSection]")));
        assert!(!wants_section(&band("section [page]")));
    }
}
