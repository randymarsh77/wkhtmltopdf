//! Finds the marks that an engine has put into a PDF to say where the headings
//! and links of a page are: see [`wkhtmltopdf_core::renderer::PageFacts`].

use lopdf::content::Content;
use lopdf::{Dictionary, Document, Error, Object, ObjectId};
use wkhtmltopdf_core::renderer::{MARK_OPACITY, MARK_SCHEME};

use crate::scale::inherited;

/// Where something is in a document.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Place {
    /// Counted from 0.
    pub(crate) page: usize,
    /// In points, as the document counts them.
    pub(crate) left: f64,
    pub(crate) top: f64,
}

/// A part of a page that has a mark.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Area {
    /// Counted from 0.
    pub(crate) page: usize,
    /// Left, bottom, right and top in points, as the document counts them.
    pub(crate) sides: [f64; 4],
}

/// The first of the areas of a mark, from its top left.
pub(crate) fn place(areas: &[Area]) -> Option<Place> {
    let &Area { page, sides } = areas.first()?;
    let [left, _, _, top] = sides;
    Some(Place { page, left, top })
}

/// The areas of each of `count` marks, in the order of the pages, and none for
/// those that are not there.  Those that are links are removed from the document,
/// and the others are invisible.
pub(crate) fn take(doc: &mut Document, count: usize) -> Result<Vec<Vec<Area>>, Error> {
    let mut places = vec![Vec::new(); count];
    if count == 0 {
        return Ok(places);
    }
    let pages: Vec<ObjectId> = doc.page_iter().collect();
    for (index, page) in pages.iter().enumerate() {
        take_links(doc, index, *page, &mut places)?;
    }
    if places.iter().all(Vec::is_empty) {
        for (page, id) in pages.into_iter().enumerate() {
            let resources = inherited(doc, id, b"Resources");
            let mut search = Search {
                doc,
                page,
                places: &mut places,
            };
            let resources = resources.as_ref().and_then(|dict| dict.as_dict().ok());
            let content = doc.get_page_content(id);
            search.content(&content, resources, State::default(), 0);
        }
    }
    Ok(places)
}

fn take_links(
    doc: &mut Document,
    index: usize,
    page: ObjectId,
    places: &mut [Vec<Area>],
) -> Result<(), Error> {
    let Ok(annotations) = doc.get_dictionary(page)?.get(b"Annots") else {
        return Ok(());
    };
    let mut others = Vec::new();
    let mut objects = Vec::new();
    for link in doc.dereference(annotations)?.1.as_array()? {
        let Some((mark, rect, parts)) = read_link(doc, link) else {
            others.push(link.clone());
            continue;
        };
        objects.extend(parts);
        if let Some(place) = places.get_mut(mark) {
            let sides = around(&[(rect[0], rect[1]), (rect[2], rect[3])]);
            place.push(Area { page: index, sides });
        }
    }
    if objects.is_empty() {
        return Ok(());
    }
    let page = doc.get_dictionary_mut(page)?;
    if others.is_empty() {
        page.remove(b"Annots");
    } else {
        page.set("Annots", others);
    }
    for id in objects {
        doc.objects.remove(&id);
    }
    Ok(())
}

/// The number of the mark that a link is, its rectangle, and the objects it is
/// made of.  `None` for other links.
fn read_link(doc: &Document, link: &Object) -> Option<(usize, [f64; 4], Vec<ObjectId>)> {
    let mut objects = Vec::new();
    let mut open = |object| {
        let (id, object) = doc.dereference(object).ok()?;
        objects.extend(id);
        Some(object)
    };
    let link = open(link)?.as_dict().ok()?;
    let action = open(link.get(b"A").ok()?)?.as_dict().ok()?;
    let url = open(action.get(b"URI").ok()?)?.as_str().ok()?;
    let mark = std::str::from_utf8(url).ok()?;
    let mark = mark.strip_prefix(MARK_SCHEME)?.strip_prefix(':')?;
    let rect = floats(open(link.get(b"Rect").ok()?)?.as_array().ok()?);
    Some((mark.parse().ok()?, rect.try_into().ok()?, objects))
}

pub(crate) fn floats(values: &[Object]) -> Vec<f64> {
    let values = values.iter().flat_map(Object::as_float);
    values.map(f64::from).collect()
}

/// The smallest area that has all these points.
pub(crate) fn around(points: &[(f64, f64)]) -> [f64; 4] {
    let first = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    points
        .iter()
        .fold(first, |[left, bottom, right, top], (x, y)| {
            [left.min(*x), bottom.min(*y), right.max(*x), top.max(*y)]
        })
}

/// What two areas have in common, if anything.
pub(crate) fn common(a: [f64; 4], b: [f64; 4]) -> Option<[f64; 4]> {
    let both = [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ];
    (both[0] < both[2] && both[1] < both[3]).then_some(both)
}

/// What a shape is painted with.
#[derive(Clone, Copy)]
struct Paint {
    opacity: f64,
    /// `None` if it is not three numbers.
    colour: Option<[f64; 3]>,
}

/// What decides how a shape is painted, and where.
#[derive(Clone, Copy)]
struct State {
    matrix: [f64; 6],
    /// What is outside of these sides is not shown.  `None` if nothing is.
    clip: Option<[f64; 4]>,
    fill: Paint,
    line: Paint,
}

impl Default for State {
    fn default() -> Self {
        let paint = Paint {
            opacity: 1.0,
            colour: None,
        };
        Self {
            matrix: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            clip: Some([f64::MIN, f64::MIN, f64::MAX, f64::MAX]),
            fill: paint,
            line: paint,
        }
    }
}

impl State {
    fn concat(&mut self, m: &[f64]) {
        let &[a, b, c, d, e, f] = m else { return };
        let n = self.matrix;
        self.matrix = [
            a * n[0] + b * n[2],
            a * n[1] + b * n[3],
            c * n[0] + d * n[2],
            c * n[1] + d * n[3],
            e * n[0] + f * n[2] + n[4],
            e * n[1] + f * n[3] + n[5],
        ];
    }

    fn point(&self, x: f64, y: f64) -> (f64, f64) {
        let [a, b, c, d, e, f] = self.matrix;
        (a * x + c * y + e, b * x + d * y + f)
    }
}

impl Paint {
    /// The number of the mark that is painted like this.
    fn mark(&self) -> Option<usize> {
        if (self.opacity - MARK_OPACITY).abs() > MARK_OPACITY / 4.0 {
            return None;
        }
        let bytes = self.colour?.map(|part| (part * 255.0).round() as usize);
        let [red, green, blue] = bytes;
        (red << 16 | green << 8 | blue).checked_sub(1)
    }
}

/// Looks for areas on a page.
struct Search<'a> {
    doc: &'a Document,
    page: usize,
    places: &'a mut [Vec<Area>],
}

impl Search<'_> {
    /// Follow what a page draws.  What cannot be read has no marks.
    fn content(
        &mut self,
        content: &[u8],
        resources: Option<&Dictionary>,
        mut state: State,
        depth: u32,
    ) {
        let Ok(content) = Content::decode(content) else {
            return;
        };
        let resource = |kind: &[u8], name: &Object| {
            let resources = self.doc.get_dict_in_dict(resources?, kind).ok()?;
            let object = resources.get(name.as_name().ok()?).ok()?;
            Some(self.doc.dereference(object).ok()?.1)
        };
        let mut found = Vec::new();
        let mut path = Vec::new();
        let mut is_clip = false;
        let mut forms = Vec::new();
        let mut saved = Vec::new();
        for operation in &content.operations {
            let operands = &operation.operands;
            match (operation.operator.as_str(), &operands[..]) {
                ("q", _) => saved.push(state),
                ("Q", _) => state = saved.pop().unwrap_or(state),
                ("cm", _) => state.concat(&floats(operands)),
                ("rg" | "sc" | "scn", _) => state.fill.colour = floats(operands).try_into().ok(),
                ("RG" | "SC" | "SCN", _) => state.line.colour = floats(operands).try_into().ok(),
                ("g" | "k" | "cs", _) => state.fill.colour = None,
                ("G" | "K" | "CS", _) => state.line.colour = None,
                ("gs", [name]) => {
                    let settings = resource(b"ExtGState", name);
                    let settings = settings.and_then(|settings| settings.as_dict().ok());
                    for (paint, key) in [(&mut state.fill, b"ca"), (&mut state.line, b"CA")] {
                        let opacity = settings.and_then(|settings| settings.get(key).ok());
                        let opacity = opacity.and_then(|opacity| opacity.as_float().ok());
                        paint.opacity = opacity.map_or(paint.opacity, f64::from);
                    }
                }
                ("re", _) => {
                    if let [x, y, width, height] = floats(operands)[..] {
                        path.push(state.point(x, y));
                        path.push(state.point(x + width, y + height));
                    }
                }
                // Of a square that is turned.
                ("m" | "l", _) => {
                    if let [x, y] = floats(operands)[..] {
                        path.push(state.point(x, y));
                    }
                }
                // Of rounded corners, which end at the sides.
                ("c" | "v" | "y", _) => {
                    if let [.., x, y] = floats(operands)[..] {
                        path.push(state.point(x, y));
                    }
                }
                ("W" | "W*", _) => is_clip = true,
                (paint @ ("f" | "F" | "f*" | "n" | "S" | "s" | "B" | "B*" | "b" | "b*"), _) => {
                    let sides = around(&path);
                    path.clear();
                    let visible = state.clip.and_then(|clip| common(clip, sides));
                    let mark = match paint {
                        "f" | "F" | "f*" => state.fill.mark(),
                        "S" | "s" => state.line.mark(),
                        _ => None,
                    };
                    if let (Some(mark), Some(sides)) = (mark, visible) {
                        let page = self.page;
                        found.push((mark, Area { page, sides }));
                    }
                    if std::mem::take(&mut is_clip) {
                        state.clip = visible;
                    }
                }
                ("Do", [name]) => {
                    let form = resource(b"XObject", name).and_then(|form| form.as_stream().ok());
                    let kind = form.and_then(|form| form.dict.get(b"Subtype").ok()?.as_name().ok());
                    if let (Some(form), Some(b"Form")) = (form, kind) {
                        forms.push((form, state));
                    }
                }
                _ => {}
            }
        }
        for (mark, place) in found {
            if let Some(known) = self.places.get_mut(mark) {
                known.push(place);
            }
        }
        // Deeper than any real one, so that one that contains itself ends.
        if depth > 20 {
            return;
        }
        for (form, mut state) in forms {
            if let Ok(matrix) = form.dict.get(b"Matrix").and_then(Object::as_array) {
                state.concat(&floats(matrix));
            }
            // A group is painted as a picture is, and lines in it as it is.
            if form.dict.has(b"Group") {
                state.line.opacity = state.fill.opacity;
            }
            let own = self.doc.get_dict_in_dict(&form.dict, b"Resources").ok();
            if let Ok(content) = form.get_plain_content() {
                self.content(&content, own.or(resources), state, depth + 1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use lopdf::{dictionary, Stream};

    use super::*;

    fn document(content: &str, page: Dictionary) -> (Document, ObjectId) {
        let mut doc = Document::new();
        let content = doc.add_object(Stream::new(Dictionary::new(), content.into()));
        let mut dict = dictionary! { "Type" => "Page", "Contents" => content };
        dict.extend(&page);
        let page = doc.add_object(dict);
        let pages = doc.add_object(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page.into()],
            "Count" => 1,
        });
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", catalog);
        (doc, page)
    }

    fn area(sides: [f64; 4]) -> Vec<Area> {
        vec![Area { page: 0, sides }]
    }

    fn assert_near(areas: &[Vec<Area>], expected: &[Vec<Area>]) {
        let round = |areas: &[Vec<Area>]| -> Vec<_> {
            let sides = |area: &Area| area.sides.map(|side| (side * 1000.0).round());
            let areas = areas.iter().map(|areas| areas.iter().map(sides).collect());
            areas.collect::<Vec<Vec<_>>>()
        };
        assert_eq!(round(areas), round(expected));
    }

    #[test]
    fn links_that_are_marks_are_removed() {
        let (mut doc, page) = document("", Dictionary::new());
        let mut link = |url: &str| {
            let action = doc.add_object(dictionary! {
                "S" => "URI",
                "URI" => Object::string_literal(url),
            });
            doc.add_object(dictionary! {
                "Subtype" => "Link",
                "Rect" => vec![10.into(), 20.into(), 30.into(), 40.into()],
                "A" => action,
            })
        };
        let marks = [link("wkhtmltopdf-heading:1"), link("wkhtmltopdf-heading:7")];
        let other = link("http://a/wkhtmltopdf-heading:0");
        let links = [marks[0], other, marks[1]].map(Object::from).to_vec();
        doc.get_dictionary_mut(page)
            .expect("page")
            .set("Annots", links);

        let before = doc.objects.len();
        let places = take(&mut doc, 3).expect("places");
        assert_eq!(places, [vec![], area([10.0, 20.0, 30.0, 40.0]), vec![]]);
        let page = doc.get_dictionary(page).expect("page");
        let left = page.get(b"Annots").and_then(Object::as_array);
        assert_eq!(left.expect("links"), &[other.into()]);
        // Two links with their actions.
        assert_eq!(doc.objects.len(), before - 4);
    }

    #[test]
    fn areas_are_found_where_they_are_drawn() {
        let resources = dictionary! {
            "ExtGState" => dictionary! {
                "M" => dictionary! { "ca" => 0.0039 },
                "N" => dictionary! { "ca" => 1 },
            },
        };
        let mut form = dictionary! {
            "Subtype" => "Form",
            "Group" => dictionary! { "S" => "Transparency" },
            "Matrix" => vec![1.into(), 0.into(), 0.into(), 1.into(), 5.into(), 0.into()],
        };
        form.set("Resources", resources.clone());
        let form = Stream::new(
            form,
            b"/M gs 0 .0039 .0039 rg 0 0 1 1 re f \
                                      0 0 .0275 RG 0 0 m 4 0 l 4 4 l s"
                .to_vec(),
        );
        let content = "0 0 .0039 rg 9 9 1 1 re f \
                       q .5 0 0 -.5 100 200 cm /M gs 0 0 .0039 rg 8 20 1 1 re f \
                       0 0 .0078 rg 0 0 1 1 re f /F Do Q q 7 7 9 9 re W n Q \
                       q /M gs 0 0 .0157 rg 50 60 m 51 61 l 52 60 l h f Q \
                       q 0 0 20 20 re W n 5 5 90 90 re W n /M gs 0 0 .0196 rg \
                       10 0 m 40 0 l 50 0 50 10 50 10 c 50 30 l f \
                       0 0 .0235 rg 30 5 9 9 re f 5 5 2 2 re f 9 9 2 2 re f Q \
                       /N gs 0 0 .0118 rg 0 0 1 1 re f";
        let (mut doc, page) = document(content, Dictionary::new());
        let mut resources = resources;
        let form = doc.add_object(form);
        resources.set("XObject", dictionary! { "F" => form });
        doc.get_dictionary_mut(page)
            .expect("page")
            .set("Resources", resources);

        let mut expected = vec![Vec::new(); 300];
        expected[0] = area([104.0, 189.5, 104.5, 190.0]);
        expected[1] = area([100.0, 199.5, 100.5, 200.0]);
        expected[3] = area([50.0, 60.0, 52.0, 61.0]);
        // Only what is shown of them, if anything is.
        expected[4] = area([10.0, 5.0, 20.0, 20.0]);
        expected[5] = [[5.0, 5.0, 7.0, 7.0], [9.0, 9.0, 11.0, 11.0]]
            .map(|sides| area(sides)[0])
            .to_vec();
        expected[6] = area([102.5, 198.0, 104.5, 200.0]);
        // 0x000101 is 257.
        expected[256] = area([102.5, 199.5, 103.0, 200.0]);
        assert_near(&take(&mut doc, 300).expect("areas"), &expected);
    }
}
