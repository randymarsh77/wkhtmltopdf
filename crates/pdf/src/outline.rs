//! The headings of a document as a tree, as the original makes it: for the
//! outline of the PDF, for `--dump-outline`, and for the names of sections in
//! headers and footers.

use std::fmt::Write;

use lopdf::{dictionary, Dictionary, Document, Error, Object, ObjectId};

use crate::marks::Place;

/// How many levels have a name in headers and footers.
pub(crate) const SECTION_LEVELS: usize = 3;

/// A heading of an object.
#[derive(Clone)]
pub(crate) struct Heading {
    /// 1 for `<h1>`.
    pub(crate) level: u32,
    pub(crate) text: String,
    /// `None` if it is not visible.
    pub(crate) place: Option<Place>,
    /// Where its box is, as in [`wkhtmltopdf_core::renderer::Heading::area`].
    pub(crate) area: [f64; 4],
}

/// The headings of a whole document.
#[derive(Default)]
pub(crate) struct Outline {
    /// One for each object, whose children are the headings.
    objects: Vec<Item>,
    page_count: usize,
    anchor_count: u32,
}

#[derive(Default)]
struct Item {
    title: String,
    /// That of the heading in its page, or 0 for an object.
    level: u32,
    /// Counted from 1.  That of an object is the last one before it.
    page: usize,
    place: Option<Place>,
    area: [f64; 4],
    /// What the original calls the heading, and its entry in the table of
    /// contents, in links.
    anchors: [String; 2],
    children: Vec<Item>,
    /// It is an object that is not in the outline, and has no names.
    is_skipped: bool,
}

impl Item {
    /// Left, bottom, right and top of the box of a heading in points.
    fn sides(&self) -> Option<[f64; 4]> {
        let place = self.place?;
        let [right, down, width, height] = self.area;
        let (left, top) = (place.left + right, place.top - down);
        Some([left, top - height, left + width, top])
    }
}

/// A heading that is visible, in the finished document.
pub(crate) struct FoundHeading<'a> {
    /// The index of its object.
    pub(crate) object: usize,
    /// Where its box starts, with the page in the whole document.
    pub(crate) place: Place,
    /// Left, bottom, right and top of its box in points.
    pub(crate) sides: [f64; 4],
    /// The names of the heading, and of its entry in the table of contents.
    pub(crate) anchors: &'a [String; 2],
}

impl Outline {
    /// Add an object that is not in the outline.
    pub(crate) fn skip(&mut self, pages: usize) {
        self.objects.push(Item {
            page: self.page_count,
            is_skipped: true,
            ..Item::default()
        });
        self.page_count += pages;
    }

    /// Add an object with its title and its headings.
    pub(crate) fn add(
        &mut self,
        title: String,
        headings: impl IntoIterator<Item = Heading>,
        pages: usize,
    ) {
        let headings = headings.into_iter();
        let headings = headings.filter_map(|heading| Some((heading.place?, heading)));
        let mut headings: Vec<_> = headings.collect();
        // From top to bottom and then from left to right, whatever the order in
        // the page is.  Points have more digits than two headings side by side
        // agree on.
        headings.sort_by_key(|(place, _)| {
            let round = |value: f64| value.round() as i64;
            (place.page, -round(place.top), round(place.left))
        });
        let mut object = Item {
            title,
            page: self.page_count,
            ..Item::default()
        };
        // The headings that the next one can be in, by the level they have in
        // the page.  An `<h4>` after an `<h1>` is one level below it.
        let mut levels: Vec<u32> = Vec::new();
        for (place, heading) in headings {
            while levels.last().is_some_and(|above| *above >= heading.level) {
                levels.pop();
            }
            let mut siblings = &mut object.children;
            for _ in &levels {
                let Some(parent) = siblings.last_mut() else {
                    unreachable!("each level has a heading");
                };
                siblings = &mut parent.children;
            }
            levels.push(heading.level);
            siblings.push(Item {
                title: heading.text,
                level: heading.level,
                page: self.page_count + place.page + 1,
                place: Some(place),
                area: heading.area,
                ..Item::default()
            });
        }
        self.objects.push(object);
        self.page_count += pages;
    }

    /// Give names to the headings of the objects, for links.  As in the original,
    /// tables of contents come after all others, and links to their own headings
    /// and to the entries of these have the same name.
    pub(crate) fn name(&mut self, is_toc: impl Fn(usize) -> bool) {
        let mut objects = std::mem::take(&mut self.objects);
        for wanted in [false, true] {
            for (index, object) in objects.iter_mut().enumerate() {
                if is_toc(index) == wanted && !object.is_skipped {
                    self.name_item(object, wanted);
                }
            }
        }
        self.objects = objects;
    }

    fn name_item(&mut self, item: &mut Item, is_toc: bool) {
        item.anchors = self.new_anchors();
        if is_toc {
            item.anchors[1] = item.anchors[0].clone();
        }
        for child in &mut item.children {
            self.name_item(child, is_toc);
        }
    }

    /// All headings that are visible.
    pub(crate) fn headings(&self) -> Vec<FoundHeading<'_>> {
        fn add<'a>(object: usize, item: &'a Item, found: &mut Vec<FoundHeading<'a>>) {
            if let Some(sides) = item.sides() {
                let [left, _, _, top] = sides;
                found.push(FoundHeading {
                    object,
                    place: Place {
                        page: item.page - 1,
                        left,
                        top,
                    },
                    sides,
                    anchors: &item.anchors,
                });
            }
            for child in &item.children {
                add(object, child, found);
            }
        }
        let mut found = Vec::new();
        for (index, object) in self.objects.iter().enumerate() {
            add(index, object, &mut found);
        }
        found
    }

    fn new_anchors(&mut self) -> [String; 2] {
        [(); 2].map(|()| {
            let mut number = self.anchor_count;
            self.anchor_count += 1;
            let mut digits = Vec::new();
            loop {
                digits.extend(char::from_digit(number % 36, 36));
                number /= 36;
                if number == 0 {
                    break;
                }
            }
            let digits: String = digits.into_iter().rev().collect();
            format!("__WKANCHOR_{digits}")
        })
    }

    /// The file that `--dump-outline` writes, with headings down to the level
    /// `depth` in their page.
    pub(crate) fn to_xml(&self, page_offset: i32, depth: u32) -> String {
        let mut xml = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <outline xmlns=\"http://wkhtmltopdf.org/outline\">\n",
        );
        write_xml(&mut xml, &self.objects, page_offset, depth, 1);
        xml + "</outline>\n"
    }

    /// The section, the subsection and the one below that each page belongs to.
    ///
    /// It is the first one that starts on the page, or else that of the page
    /// before.  As in the original, a new section does not end the subsection.
    pub(crate) fn sections(&self) -> Vec<[&str; SECTION_LEVELS]> {
        let mut starts = vec![[None; SECTION_LEVELS]; self.page_count];
        for object in &self.objects {
            find_starts(&object.children, 0, &mut starts);
        }
        let mut current = [""; SECTION_LEVELS];
        let pages = starts.into_iter().map(|starts| {
            for (current, start) in current.iter_mut().zip(starts) {
                *current = start.unwrap_or(current);
            }
            current
        });
        pages.collect()
    }

    /// Write the first `depth` levels into a PDF.  Without headings there is no
    /// outline.
    pub(crate) fn write(&self, doc: &mut Document, depth: u32) -> Result<(), Error> {
        let items: Vec<&Item> = self.objects.iter().flat_map(|o| &o.children).collect();
        if items.is_empty() || depth == 0 {
            return Ok(());
        }
        let pages: Vec<ObjectId> = doc.page_iter().collect();
        let root = doc.new_object_id();
        let mut dict = dictionary! { "Type" => "Outlines", "Count" => items.len() as i64 };
        dict.extend(&write_items(doc, &pages, root, &items, depth));
        doc.set_object(root, dict);
        let catalog = doc.catalog_mut()?;
        catalog.set("Outlines", root);
        catalog.set("PageMode", "UseOutlines");
        Ok(())
    }
}

fn write_xml(xml: &mut String, items: &[Item], page_offset: i32, depth: u32, indent: usize) {
    let is_in = |item: &&Item| item.level <= depth;
    let margin = "  ".repeat(indent);
    for item in items.iter().filter(is_in) {
        let page = item.page as i64 + i64::from(page_offset);
        let title = escape_xml(&item.title);
        let [link, back] = &item.anchors;
        let _ = write!(
            xml,
            "{margin}<item title=\"{title}\" page=\"{page}\" link=\"{link}\" backLink=\"{back}\""
        );
        // What is in one has a higher level.
        if !item.children.iter().any(|child| is_in(&child)) {
            *xml += "/>\n";
        } else {
            *xml += ">\n";
            write_xml(xml, &item.children, page_offset, depth, indent + 1);
            let _ = writeln!(xml, "{margin}</item>");
        }
    }
}

fn escape_xml(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn find_starts<'a>(
    items: &'a [Item],
    level: usize,
    starts: &mut [[Option<&'a str>; SECTION_LEVELS]],
) {
    if level == SECTION_LEVELS {
        return;
    }
    for item in items {
        if let Some(starts) = starts.get_mut(item.page - 1) {
            starts[level].get_or_insert(&item.title);
        }
        find_starts(&item.children, level + 1, starts);
    }
}

/// Write items that are next to each other, closed.  Gives what their parent
/// needs to find them.
fn write_items(
    doc: &mut Document,
    pages: &[ObjectId],
    parent: ObjectId,
    items: &[&Item],
    depth: u32,
) -> Dictionary {
    let ids: Vec<ObjectId> = items.iter().map(|_| doc.new_object_id()).collect();
    for (index, item) in items.iter().enumerate() {
        let mut dict = dictionary! {
            "Title" => lopdf::text_string(&item.title),
            "Parent" => parent,
        };
        if let (Some(page), Some([left, _, _, top])) = (pages.get(item.page - 1), item.sides()) {
            let [left, top] = [left, top].map(|number| Object::Real(number as f32));
            let place = vec![(*page).into(), "XYZ".into(), left, top, Object::Null];
            dict.set("Dest", place);
        }
        if index > 0 {
            dict.set("Prev", ids[index - 1]);
        }
        if let Some(next) = ids.get(index + 1) {
            dict.set("Next", *next);
        }
        if depth > 1 && !item.children.is_empty() {
            let children: Vec<&Item> = item.children.iter().collect();
            dict.set("Count", -(children.len() as i64));
            dict.extend(&write_items(doc, pages, ids[index], &children, depth - 1));
        }
        doc.set_object(ids[index], dict);
    }
    let mut ends = Dictionary::new();
    if let (Some(first), Some(last)) = (ids.first(), ids.last()) {
        ends.set("First", *first);
        ends.set("Last", *last);
    }
    ends
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An outline of two objects with a skipped one between them.
    fn outline() -> Outline {
        let heading = |level, text: &str, page, left, top| Heading {
            level,
            text: text.to_owned(),
            place: Some(Place { page, left, top }),
            area: [-1.0, 2.0, 30.0, 10.0],
        };
        let mut outline = Outline::default();
        let first = [
            heading(2, "Right", 0, 90.0, 600.2),
            heading(2, "Left & \"right\"", 0, 10.0, 600.0),
            heading(1, "One", 0, 10.0, 700.0),
            heading(4, "Deep", 1, 10.0, 700.0),
            heading(1, "Two", 2, 10.0, 700.0),
            heading(1, "Three", 2, 10.0, 600.0),
            Heading {
                place: None,
                ..heading(1, "Hidden", 0, 0.0, 0.0)
            },
        ];
        outline.add("A".into(), first, 3);
        outline.skip(2);
        outline.add("B".into(), [heading(3, "Last", 1, 0.0, 9.0)], 2);
        outline.name(|_| false);
        outline
    }

    #[test]
    fn the_dump_is_that_of_the_original() {
        let anchors = |link, back| format!("link=\"{link}\" backLink=\"{back}\"");
        let anchors =
            |link, back| anchors(format!("__WKANCHOR_{link}"), format!("__WKANCHOR_{back}"));
        let expected = [
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>".into(),
            "<outline xmlns=\"http://wkhtmltopdf.org/outline\">".into(),
            format!("  <item title=\"A\" page=\"10\" {}>", anchors("0", "1")),
            format!("    <item title=\"One\" page=\"11\" {}>", anchors("2", "3")),
            format!(
                "      <item title=\"Left &amp; &quot;right&quot;\" page=\"11\" {}/>",
                anchors("4", "5")
            ),
            format!(
                "      <item title=\"Right\" page=\"11\" {}>",
                anchors("6", "7")
            ),
            format!(
                "        <item title=\"Deep\" page=\"12\" {}/>",
                anchors("8", "9")
            ),
            "      </item>".into(),
            "    </item>".into(),
            format!(
                "    <item title=\"Two\" page=\"13\" {}/>",
                anchors("a", "b")
            ),
            format!(
                "    <item title=\"Three\" page=\"13\" {}/>",
                anchors("c", "d")
            ),
            "  </item>".into(),
            "  <item title=\"\" page=\"13\" link=\"\" backLink=\"\"/>".into(),
            format!("  <item title=\"B\" page=\"15\" {}>", anchors("e", "f")),
            format!(
                "    <item title=\"Last\" page=\"17\" {}/>",
                anchors("g", "h")
            ),
            "  </item>".into(),
            "</outline>\n".into(),
        ];
        assert_eq!(outline().to_xml(10, 9), expected.join("\n"));
    }

    #[test]
    fn a_page_belongs_to_the_first_section_on_it_or_the_last_before() {
        let left = "Left & \"right\"";
        let two = ["Two", left, "Deep"];
        assert_eq!(
            outline().sections(),
            [
                ["One", left, ""],
                ["One", left, "Deep"],
                two,
                two,
                two,
                two,
                ["Last", left, "Deep"],
            ]
        );
    }

    #[test]
    fn deep_headings_can_be_left_out() {
        let titles = |depth| -> Vec<String> {
            let xml = outline().to_xml(0, depth);
            let titles = xml.split("title=\"").skip(1);
            titles
                .map(|rest| rest[..rest.find('"').expect("an end")].to_owned())
                .collect()
        };
        assert_eq!(titles(1), ["A", "One", "Two", "Three", "", "B"]);
        assert_eq!(titles(3).len(), 9);
        assert_eq!(titles(4).len(), 10);
    }

    #[test]
    fn headings_have_their_page_in_the_document() {
        let outline = outline();
        let headings = outline.headings();
        let last = headings.last().expect("a heading");
        assert_eq!((last.object, last.place.page), (2, 6));
        assert_eq!(last.sides, [-1.0, -3.0, 29.0, 7.0]);
        assert_eq!(last.anchors, &["__WKANCHOR_g", "__WKANCHOR_h"]);
    }

    #[test]
    fn names_in_a_toc_are_the_last_ones() {
        let mut outline = outline();
        outline.anchor_count = 0;
        outline.name(|index| index == 0);
        let headings = outline.headings();
        let names: Vec<_> = headings.iter().map(|heading| heading.anchors).collect();
        // Seen with wkhtmltopdf 0.12.6.1.
        assert_eq!(names[0], &["__WKANCHOR_6", "__WKANCHOR_6"]);
        assert_eq!(names[6], &["__WKANCHOR_2", "__WKANCHOR_3"]);
    }
}
