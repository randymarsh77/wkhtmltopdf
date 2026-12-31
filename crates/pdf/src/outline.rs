//! The headings of a document as a tree, as the original makes it: for the
//! outline of the PDF, for `--dump-outline`, and for the names of sections in
//! headers and footers.

use std::fmt::Write;

use lopdf::{dictionary, Dictionary, Document, Error, Object, ObjectId};

use crate::marks::Place;

/// How many levels have a name in headers and footers.
pub(crate) const SECTION_LEVELS: usize = 3;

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
    /// Counted from 1.  That of an object is the last one before it.
    page: usize,
    place: Option<Place>,
    /// What the original calls the heading, and its entry in the table of
    /// contents, in links.
    anchors: [String; 2],
    children: Vec<Item>,
}

impl Outline {
    /// Add an object that is not in the outline.
    pub(crate) fn skip(&mut self, pages: usize) {
        self.objects.push(Item {
            page: self.page_count,
            ..Item::default()
        });
        self.page_count += pages;
    }

    /// Add an object with its title and its headings: the level in the page, 1
    /// for `<h1>`, the text and the place.  One without a place is not visible.
    pub(crate) fn add(
        &mut self,
        title: String,
        headings: impl Iterator<Item = ((u32, String), Option<Place>)>,
        pages: usize,
    ) {
        let headings = headings.filter_map(|(heading, place)| Some((heading, place?)));
        let mut headings: Vec<_> = headings.collect();
        // From top to bottom and then from left to right, whatever the order in
        // the page is.  Points have more digits than two headings side by side
        // agree on.
        headings.sort_by_key(|(_, place)| {
            let round = |value: f64| value.round() as i64;
            (place.page, -round(place.top), round(place.left))
        });
        let mut object = Item {
            title,
            page: self.page_count,
            place: None,
            anchors: self.new_anchors(),
            children: Vec::new(),
        };
        // The headings that the next one can be in, by the level they have in
        // the page.  An `<h4>` after an `<h1>` is one level below it.
        let mut levels: Vec<u32> = Vec::new();
        for ((level, text), place) in headings {
            while levels.last().is_some_and(|above| *above >= level) {
                levels.pop();
            }
            let anchors = self.new_anchors();
            let mut siblings = &mut object.children;
            for _ in &levels {
                let Some(parent) = siblings.last_mut() else {
                    unreachable!("each level has a heading");
                };
                siblings = &mut parent.children;
            }
            siblings.push(Item {
                title: text,
                page: self.page_count + place.page + 1,
                place: Some(place),
                anchors,
                children: Vec::new(),
            });
            levels.push(level);
        }
        self.objects.push(object);
        self.page_count += pages;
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

    /// The file that `--dump-outline` writes.
    pub(crate) fn to_xml(&self, page_offset: i32) -> String {
        let mut xml = String::from(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <outline xmlns=\"http://wkhtmltopdf.org/outline\">\n",
        );
        write_xml(&mut xml, &self.objects, page_offset, 1);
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

fn write_xml(xml: &mut String, items: &[Item], page_offset: i32, depth: usize) {
    let indent = "  ".repeat(depth);
    for item in items {
        let page = item.page as i64 + i64::from(page_offset);
        let title = escape_xml(&item.title);
        let [link, back] = &item.anchors;
        let _ = write!(
            xml,
            "{indent}<item title=\"{title}\" page=\"{page}\" link=\"{link}\" backLink=\"{back}\""
        );
        if item.children.is_empty() {
            *xml += "/>\n";
        } else {
            *xml += ">\n";
            write_xml(xml, &item.children, page_offset, depth + 1);
            let _ = writeln!(xml, "{indent}</item>");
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
        if let (Some(page), Some(place)) = (pages.get(item.page - 1), item.place) {
            let place = [place.left, place.top].map(|number| Object::Real(number as f32));
            let [left, top] = place;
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
        let heading = |level, text: &str, page, left, top| {
            let place = Place { page, left, top };
            ((level, text.to_owned()), Some(place))
        };
        let mut outline = Outline::default();
        let first = [
            heading(2, "Right", 0, 90.0, 600.2),
            heading(2, "Left & \"right\"", 0, 10.0, 600.0),
            heading(1, "One", 0, 10.0, 700.0),
            heading(4, "Deep", 1, 10.0, 700.0),
            heading(1, "Two", 2, 10.0, 700.0),
            heading(1, "Three", 2, 10.0, 600.0),
            ((1, "Hidden".into()), None),
        ];
        outline.add("A".into(), first.into_iter(), 3);
        outline.skip(2);
        outline.add("B".into(), [heading(3, "Last", 1, 0.0, 9.0)].into_iter(), 2);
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
        assert_eq!(outline().to_xml(10), expected.join("\n"));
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
}
