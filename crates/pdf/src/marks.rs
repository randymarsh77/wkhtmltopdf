//! Finds the marks that an engine has put at the headings of a page: see
//! [`wkhtmltopdf_core::renderer::PageFacts::headings`].

use lopdf::content::Content;
use lopdf::{Dictionary, Document, Error, Object, ObjectId};
use wkhtmltopdf_core::renderer::{MARK_OPACITY, MARK_SCHEME};

use crate::scale::inherited;

/// Where something is in a document.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Place {
    /// Counted from 0.
    pub(crate) page: usize,
    /// In points, as the document counts them.
    pub(crate) left: f64,
    pub(crate) top: f64,
}

/// The places of `count` marks, and `None` for those that are not there.  Those
/// that are links are removed from the document, and the others are invisible.
pub(crate) fn take(doc: &mut Document, count: usize) -> Result<Vec<Option<Place>>, Error> {
    let mut places = vec![None; count];
    if count == 0 {
        return Ok(places);
    }
    let pages: Vec<ObjectId> = doc.page_iter().collect();
    for (index, page) in pages.iter().enumerate() {
        take_links(doc, index, *page, &mut places)?;
    }
    if places.iter().all(Option::is_none) {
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
    places: &mut [Option<Place>],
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
            place.get_or_insert(Place {
                page: index,
                left: rect[0].min(rect[2]),
                top: rect[1].max(rect[3]),
            });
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

fn floats(values: &[Object]) -> Vec<f64> {
    let values = values.iter().flat_map(Object::as_float);
    values.map(f64::from).collect()
}

/// What decides how a rectangle is filled, and where.
#[derive(Clone, Copy)]
struct State {
    matrix: [f64; 6],
    opacity: f64,
    /// `None` if it is not three numbers.
    colour: Option<[f64; 3]>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            matrix: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            opacity: 1.0,
            colour: None,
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

    /// The number of the mark that is filled like this.
    fn mark(&self) -> Option<usize> {
        if (self.opacity - MARK_OPACITY).abs() > MARK_OPACITY / 4.0 {
            return None;
        }
        let bytes = self.colour?.map(|part| (part * 255.0).round() as usize);
        let [red, green, blue] = bytes;
        (red << 16 | green << 8 | blue).checked_sub(1)
    }
}

/// Looks for squares on a page.
struct Search<'a> {
    doc: &'a Document,
    page: usize,
    places: &'a mut [Option<Place>],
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
        let mut forms = Vec::new();
        let mut saved = Vec::new();
        for operation in &content.operations {
            let operands = &operation.operands;
            match (operation.operator.as_str(), &operands[..]) {
                ("q", _) => saved.push(state),
                ("Q", _) => state = saved.pop().unwrap_or(state),
                ("cm", _) => state.concat(&floats(operands)),
                ("rg" | "sc" | "scn", _) => state.colour = floats(operands).try_into().ok(),
                ("g" | "k" | "cs", _) => state.colour = None,
                ("gs", [name]) => {
                    let settings = resource(b"ExtGState", name);
                    let opacity = settings.and_then(|settings| {
                        let opacity = settings.as_dict().ok()?.get(b"ca").ok()?;
                        opacity.as_float().ok()
                    });
                    state.opacity = opacity.map_or(state.opacity, f64::from);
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
                ("f" | "F" | "f*", _) => {
                    if let Some(mark) = state.mark().filter(|_| !path.is_empty()) {
                        let place = Place {
                            page: self.page,
                            left: path.iter().map(|point| point.0).fold(f64::MAX, f64::min),
                            top: path.iter().map(|point| point.1).fold(f64::MIN, f64::max),
                        };
                        found.push((mark, place));
                    }
                    path.clear();
                }
                ("n" | "S" | "s" | "B" | "B*" | "b" | "b*", _) => path.clear(),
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
                known.get_or_insert(place);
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

    fn place(left: f64, top: f64) -> Option<Place> {
        let page = 0;
        Some(Place { page, left, top })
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
        assert_eq!(places, [None, place(10.0, 40.0), None]);
        let page = doc.get_dictionary(page).expect("page");
        let left = page.get(b"Annots").and_then(Object::as_array);
        assert_eq!(left.expect("links"), &[other.into()]);
        // Two links with their actions.
        assert_eq!(doc.objects.len(), before - 4);
    }

    #[test]
    fn squares_are_found_where_they_are_drawn() {
        let resources = dictionary! {
            "ExtGState" => dictionary! {
                "M" => dictionary! { "ca" => 0.0039 },
                "N" => dictionary! { "ca" => 1 },
            },
        };
        let mut form = dictionary! {
            "Subtype" => "Form",
            "Matrix" => vec![1.into(), 0.into(), 0.into(), 1.into(), 5.into(), 0.into()],
        };
        form.set("Resources", resources.clone());
        let form = Stream::new(form, b"/M gs 0 .0039 .0039 rg 0 0 1 1 re f".to_vec());
        let content = "0 0 .0039 rg 9 9 1 1 re f \
                       q .5 0 0 -.5 100 200 cm /M gs 0 0 .0039 rg 8 20 1 1 re f \
                       0 0 .0078 rg 0 0 1 1 re f /F Do Q 7 7 9 9 re W n \
                       q /M gs 0 0 .0157 rg 50 60 m 51 61 l 52 60 l h f Q \
                       /N gs 0 0 .0118 rg 0 0 1 1 re f";
        let (mut doc, page) = document(content, Dictionary::new());
        let mut resources = resources;
        let form = doc.add_object(form);
        resources.set("XObject", dictionary! { "F" => form });
        doc.get_dictionary_mut(page)
            .expect("page")
            .set("Resources", resources);

        let mut expected = vec![None; 300];
        expected[0] = place(104.0, 190.0);
        expected[1] = place(100.0, 200.0);
        expected[3] = place(50.0, 61.0);
        // 0x000101 is 257.
        expected[256] = place(102.5, 200.0);
        assert_eq!(take(&mut doc, 300).expect("places"), expected);
    }
}
