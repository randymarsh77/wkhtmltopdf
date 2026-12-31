//! Scales the pages of a finished PDF: see [`wkhtmltopdf_core::scale`].

use std::collections::BTreeMap;

use lopdf::{dictionary, Dictionary, Document, Object, ObjectId, Stream};

/// Where a point of an engine's page is on the page asked for.
#[derive(Clone, Copy)]
pub(crate) struct Transform {
    pub(crate) scale: f64,
    pub(crate) dx: f64,
    pub(crate) dy: f64,
}

impl Transform {
    fn x(&self, x: f64) -> f64 {
        x * self.scale + self.dx
    }

    fn y(&self, y: f64) -> f64 {
        y * self.scale + self.dy
    }

    /// Transform a list of points: x, y, x, y and so on.
    fn points(&self, list: &mut [Object]) {
        for (index, value) in list.iter_mut().enumerate() {
            let transform = if index % 2 == 0 { Self::x } else { Self::y };
            self.number(value, transform);
        }
    }

    fn number(&self, value: &mut Object, transform: fn(&Self, f64) -> f64) {
        // Others are null, which leaves the reader's position as it is.
        if let Ok(number) = value.as_float() {
            *value = real(transform(self, number.into()));
        }
    }

    /// The place on a page that a link or a bookmark leads to.
    fn destination(&self, array: &mut [Object]) {
        let [Object::Reference(_) | Object::Integer(_), Object::Name(kind), place @ ..] = array
        else {
            return;
        };
        match (kind.as_slice(), place) {
            (b"XYZ", [x, y, ..]) => {
                self.number(x, Self::x);
                self.number(y, Self::y);
            }
            (b"FitH" | b"FitBH", [y, ..]) => self.number(y, Self::y),
            (b"FitV" | b"FitBV", [x, ..]) => self.number(x, Self::x),
            (b"FitR", place) => self.points(place),
            _ => {}
        }
    }

    /// Everything in an object that is a place on a page.
    pub(crate) fn object(&self, object: &mut Object) {
        match object {
            Object::Array(array) => {
                self.destination(array);
                array.iter_mut().for_each(|value| self.object(value));
            }
            Object::Dictionary(dict) => {
                // An annotation, such as a link.
                if dict.has(b"Rect") && dict.has(b"Subtype") {
                    for key in [b"Rect".as_slice(), b"QuadPoints"] {
                        if let Ok(places) = dict.get_mut(key).and_then(Object::as_array_mut) {
                            self.points(places);
                        }
                    }
                }
                dict.iter_mut().for_each(|(_, value)| self.object(value));
            }
            _ => {}
        }
    }
}

fn real(value: f64) -> Object {
    Object::Real(value as f32)
}

/// A value that a page has or inherits from the page tree.
pub(crate) fn inherited(doc: &Document, page: ObjectId, key: &[u8]) -> Option<Object> {
    let mut node = doc.get_dictionary(page).ok()?;
    // Deeper than any real tree, so that a loop in a broken one ends.
    for _ in 0..100 {
        if let Ok(value) = node.get(key) {
            return Some(doc.dereference(value).ok()?.1.clone());
        }
        let parent = node.get(b"Parent").and_then(Object::as_reference).ok()?;
        node = doc.get_dictionary(parent).ok()?;
    }
    None
}

/// Scale all pages, and give them this width and height in points.  What is at
/// the top left stays there.
pub(crate) fn scale_pages(
    doc: &mut Document,
    scale: f64,
    (width, height): (f64, f64),
) -> Result<(), lopdf::Error> {
    // The pages of one document have one size, so that one transformation is
    // right for all links between them.
    let pages: Vec<ObjectId> = doc.page_iter().collect();
    let Some(first) = pages.first() else {
        return Ok(());
    };
    let media_box: Vec<f64> = inherited(doc, *first, b"MediaBox")
        .as_ref()
        .and_then(|media_box| media_box.as_array().ok())
        .map(|sides| sides.iter().flat_map(Object::as_float))
        .map(|sides| sides.map(f64::from).collect())
        .unwrap_or_default();
    let [left, _, _, top] = media_box[..] else {
        return Err(lopdf::Error::DictKey("MediaBox".into()));
    };
    let transform = Transform {
        scale,
        dx: 0.0 - left * scale,
        dy: height - top * scale,
    };

    for object in doc.objects.values_mut() {
        transform.object(object);
    }

    let mut add_content =
        |content: String| doc.add_object(Stream::new(dictionary! {}, content.into()));
    let begin = add_content(format!(
        "q {scale:.6} 0 0 {scale:.6} {:.4} {:.4} cm\n",
        transform.dx, transform.dy
    ));
    let end = add_content("\nQ\n".into());
    let mut patterns = BTreeMap::new();
    for page in pages {
        let mut contents = vec![Object::Reference(begin)];
        contents.extend(doc.get_page_contents(page).into_iter().map(Object::from));
        contents.push(end.into());
        let resources = scale_patterns(doc, page, &transform, &mut patterns)?;

        let dict = doc.get_dictionary_mut(page)?;
        dict.set("Contents", contents);
        if let Some(resources) = resources {
            dict.set("Resources", resources);
        }
        for other in [b"CropBox".as_slice(), b"BleedBox", b"TrimBox", b"ArtBox"] {
            dict.remove(other);
        }
        let zero = || Object::Integer(0);
        dict.set("MediaBox", vec![zero(), zero(), real(width), real(height)]);
    }
    Ok(())
}

/// The resources of a page with its patterns scaled, if it has patterns.
///
/// Patterns are placed on the page itself, whatever its content does to its
/// coordinates.  `scaled` has the copies of them, by the pattern's id.  They are
/// copies because a form can use the same pattern, and is scaled as a whole.
fn scale_patterns(
    doc: &mut Document,
    page: ObjectId,
    transform: &Transform,
    scaled: &mut BTreeMap<ObjectId, ObjectId>,
) -> Result<Option<Dictionary>, lopdf::Error> {
    let Some(Object::Dictionary(mut resources)) = inherited(doc, page, b"Resources") else {
        return Ok(None);
    };
    let Ok(patterns) = resources.get(b"Pattern") else {
        return Ok(None);
    };
    let mut patterns = doc.dereference(patterns)?.1.as_dict()?.clone();
    for (_, pattern) in patterns.iter_mut() {
        let id = pattern.as_reference().ok();
        if let Some(copy) = id.and_then(|id| scaled.get(&id)) {
            *pattern = Object::Reference(*copy);
            continue;
        }
        let mut copy = doc.dereference(pattern)?.1.clone();
        let dict = match &mut copy {
            Object::Stream(stream) => &mut stream.dict,
            other => other.as_dict_mut()?,
        };
        let mut matrix = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
        if let Ok(Object::Array(values)) =
            dict.get(b"Matrix").and_then(|m| Ok(doc.dereference(m)?.1))
        {
            for (element, value) in matrix.iter_mut().zip(values) {
                *element = value.as_float()?.into();
            }
        }
        let [a, b, c, d, x, y] = matrix;
        let [a, b, c, d] = [a, b, c, d].map(|value| real(value * transform.scale));
        let place = [real(transform.x(x)), real(transform.y(y))];
        dict.set("Matrix", [vec![a, b, c, d], place.into()].concat());
        let copy = doc.add_object(copy);
        if let Some(id) = id {
            scaled.insert(id, copy);
        }
        *pattern = Object::Reference(copy);
    }
    resources.set("Pattern", patterns);
    Ok(Some(resources))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbers(object: &Object) -> Vec<f32> {
        let array = object.as_array().expect("an array");
        array.iter().flat_map(Object::as_float).collect()
    }

    #[test]
    fn everything_on_a_page_is_scaled() {
        let mut doc = Document::new();
        let pages = doc.new_object_id();
        let page = doc.new_object_id();
        let content = doc.add_object(Stream::new(dictionary! {}, b"/P scn".to_vec()));
        let pattern = doc.add_object(dictionary! {
            "PatternType" => 2,
            "Matrix" => vec![2.into(), 0.into(), 0.into(), 2.into(), 10.into(), 20.into()],
        });
        let link = doc.add_object(dictionary! {
            "Subtype" => "Link",
            "Rect" => vec![10.into(), 20.into(), 30.into(), 40.into()],
            "Dest" => vec![page.into(), "XYZ".into(), 0.into(), 400.into(), 0.into()],
        });
        let names = doc.add_object(dictionary! {
            "a" => vec![page.into(), "FitH".into(), 100.into()],
        });
        doc.set_object(
            page,
            dictionary! {
                "Type" => "Page",
                "Parent" => pages,
                "Contents" => content,
                "Annots" => vec![link.into()],
            },
        );
        // Inherited by the page.
        doc.set_object(
            pages,
            dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page.into()],
                "Count" => 1,
                "MediaBox" => vec![0.into(), 0.into(), 200.into(), 400.into()],
                "Resources" => dictionary! { "Pattern" => dictionary! { "P" => pattern } },
            },
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", catalog);

        scale_pages(&mut doc, 0.5, (100.0, 201.0)).expect("scaled");

        let dict = |id| doc.get_dictionary(id).expect("a dictionary");
        let media_box = dict(page).get(b"MediaBox").expect("MediaBox");
        assert_eq!(numbers(media_box), [0.0, 0.0, 100.0, 201.0]);
        assert_eq!(
            String::from_utf8_lossy(&doc.get_page_content(page))
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
            "q 0.500000 0 0 0.500000 0.0000 1.0000 cm /P scn Q"
        );
        let rect = dict(link).get(b"Rect").expect("Rect");
        assert_eq!(numbers(rect), [5.0, 11.0, 15.0, 21.0]);
        let target = dict(link).get(b"Dest").expect("Dest");
        assert_eq!(numbers(target), [0.0, 201.0, 0.0]);
        let target = dict(names).get(b"a").expect("a");
        assert_eq!(numbers(target), [51.0]);

        let resources = dict(page).get(b"Resources").and_then(Object::as_dict);
        let copies = resources.and_then(|r| r.get(b"Pattern")).expect("Pattern");
        let copy = copies.as_dict().and_then(|p| p.get(b"P")).expect("P");
        let copy = dict(copy.as_reference().expect("a reference"));
        let matrix = copy.get(b"Matrix").expect("Matrix");
        assert_eq!(numbers(matrix), [1.0, 0.0, 0.0, 1.0, 5.0, 11.0]);
        // A form may use the pattern as it was.
        let matrix = dict(pattern).get(b"Matrix").expect("Matrix");
        assert_eq!(numbers(matrix), [2.0, 0.0, 0.0, 2.0, 10.0, 20.0]);
    }
}
