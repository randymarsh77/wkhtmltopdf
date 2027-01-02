//! Puts pages of one PDF on the pages of another.

use std::collections::BTreeMap;

use lopdf::{dictionary, Dictionary, Document, Error, Object, ObjectId, Stream};

use wkhtmltopdf_core::renderer::PrintedPage;

use crate::links::add_links;
use crate::scale::{inherited, Transform};

/// A document whose pages become stamps for another one.
pub(crate) struct Sheet {
    doc: Document,
    pages: Vec<ObjectId>,
    /// What its pages have to be scaled by.
    scale: f64,
    /// Where its objects are in the other document.
    copies: BTreeMap<ObjectId, ObjectId>,
}

/// A page of a [`Sheet`] in the document that it is for.
pub(crate) struct Stamp {
    form: ObjectId,
    links: Vec<Dictionary>,
    left: f64,
    top: f64,
    scale: f64,
}

impl Sheet {
    pub(crate) fn load(printed: &PrintedPage) -> Result<Self, Error> {
        let mut doc = Document::load_mem(&printed.pdf)?;
        if let Some(facts) = &printed.facts {
            add_links(&mut doc, facts)?;
        }
        let pages = doc.page_iter().collect();
        Ok(Self {
            doc,
            pages,
            scale: printed.scale,
            copies: BTreeMap::new(),
        })
    }

    pub(crate) fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Copy a page, counted from 0, to `target`.  It is always the same one.
    pub(crate) fn stamp(&mut self, page: usize, target: &mut Document) -> Result<Stamp, Error> {
        let page = *self.pages.get(page).ok_or(Error::PageNumberNotFound(0))?;
        let [left, _, _, top] = media_box(&self.doc, page)?;
        let mut form = dictionary! { "Type" => "XObject", "Subtype" => "Form" };
        for (key, page_key) in [("BBox", "MediaBox"), ("Resources", "Resources")] {
            if let Some(value) = inherited(&self.doc, page, page_key.as_bytes()) {
                form.set(key, value);
            }
        }
        let form = self.copy(&form.into(), target).as_dict()?.clone();
        let mut form = Stream::new(form, self.doc.get_page_content(page));
        form.compress()?;
        let form = target.add_object(form);

        let mut links = Vec::new();
        for link in self.links(page)? {
            links.push(self.copy(&link.into(), target).as_dict()?.clone());
        }
        Ok(Stamp {
            form,
            links,
            left,
            top,
            scale: self.scale,
        })
    }

    /// The links of a page to other documents.  The others lead to a page of
    /// this one, which is not there any more.
    fn links(&self, page: ObjectId) -> Result<Vec<Dictionary>, Error> {
        let Ok(annotations) = self.doc.get_dictionary(page)?.get(b"Annots") else {
            return Ok(Vec::new());
        };
        let mut links = Vec::new();
        for link in self.doc.dereference(annotations)?.1.as_array()? {
            let link = self.doc.dereference(link)?.1.as_dict()?;
            let Ok(action) = link.get(b"A") else { continue };
            let action = self.doc.dereference(action)?.1.as_dict()?;
            if !action.has(b"URI") {
                continue;
            }
            let mut link = link.clone();
            for back in [b"P".as_slice(), b"Parent", b"StructParent"] {
                link.remove(back);
            }
            links.push(link);
        }
        Ok(links)
    }

    /// Copy an object with all that it refers to.
    fn copy(&mut self, object: &Object, target: &mut Document) -> Object {
        match object {
            Object::Reference(id) => {
                if let Some(copy) = self.copies.get(id) {
                    return Object::Reference(*copy);
                }
                let Ok(original) = self.doc.get_object(*id).cloned() else {
                    return Object::Null;
                };
                // Known before it is copied, because it may refer to itself.
                let place = target.new_object_id();
                self.copies.insert(*id, place);
                let copy = self.copy(&original, target);
                target.set_object(place, copy);
                Object::Reference(place)
            }
            Object::Array(array) => {
                let copies = array.iter().map(|value| self.copy(value, target));
                Object::Array(copies.collect())
            }
            Object::Dictionary(dict) => Object::Dictionary(self.copy_dict(dict, target)),
            Object::Stream(stream) => {
                let mut copy = stream.clone();
                copy.dict = self.copy_dict(&stream.dict, target);
                Object::Stream(copy)
            }
            other => other.clone(),
        }
    }

    fn copy_dict(&mut self, dict: &Dictionary, target: &mut Document) -> Dictionary {
        dict.iter()
            .map(|(key, value)| (key.clone(), self.copy(value, target)))
            .collect()
    }
}

/// Put stamps on a page, over what is there.  Each comes with the place of its
/// top on the page, in points from the top.
pub(crate) fn put_on_page(
    doc: &mut Document,
    page: ObjectId,
    stamps: &[(&Stamp, f64)],
) -> Result<(), Error> {
    let [left, _, _, top] = media_box(doc, page)?;
    let resources = inherited(doc, page, b"Resources");
    let mut resources = match resources {
        Some(resources) => resources.as_dict()?.clone(),
        None => Dictionary::new(),
    };
    let mut forms = match resources.get(b"XObject") {
        Ok(forms) => doc.dereference(forms)?.1.as_dict()?.clone(),
        Err(_) => Dictionary::new(),
    };
    let mut annotations = match doc.get_dictionary(page)?.get(b"Annots") {
        Ok(annotations) => doc.dereference(annotations)?.1.as_array()?.clone(),
        Err(_) => Vec::new(),
    };

    // The page may leave the drawing state in disorder.
    let mut content = String::from("\nQ\n");
    for (index, (stamp, place)) in stamps.iter().enumerate() {
        let transform = Transform {
            scale: stamp.scale,
            dx: left - stamp.left * stamp.scale,
            dy: top - place - stamp.top * stamp.scale,
        };
        let name = format!("WkStamp{index}");
        content += &format!(
            "q {:.6} 0 0 {:.6} {:.4} {:.4} cm /{name} Do Q\n",
            transform.scale, transform.scale, transform.dx, transform.dy
        );
        forms.set(name, stamp.form);
        for link in &stamp.links {
            let mut link = Object::Dictionary(link.clone());
            transform.object(&mut link);
            annotations.push(doc.add_object(link).into());
        }
    }
    resources.set("XObject", forms);

    let begin = doc.add_object(Stream::new(Dictionary::new(), b"q\n".to_vec()));
    let end = doc.add_object(Stream::new(Dictionary::new(), content.into()));
    let mut contents = vec![Object::Reference(begin)];
    contents.extend(doc.get_page_contents(page).into_iter().map(Object::from));
    contents.push(end.into());

    let dict = doc.get_dictionary_mut(page)?;
    dict.set("Contents", contents);
    dict.set("Resources", resources);
    if !annotations.is_empty() {
        dict.set("Annots", annotations);
    }
    Ok(())
}

/// The sides of a page: left, bottom, right and top.
fn media_box(doc: &Document, page: ObjectId) -> Result<[f64; 4], Error> {
    let missing = || Error::DictKey("MediaBox".into());
    let sides = inherited(doc, page, b"MediaBox").ok_or_else(missing)?;
    let sides: Vec<f64> = sides
        .as_array()?
        .iter()
        .flat_map(Object::as_float)
        .map(f64::from)
        .collect();
    sides.try_into().map_err(|_| missing())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A document with one page of 200 x 400 points.
    fn document(content: &str, page: Dictionary) -> (Document, ObjectId) {
        let mut doc = Document::new();
        let pages = doc.new_object_id();
        let content = doc.add_object(Stream::new(Dictionary::new(), content.into()));
        let mut dict = dictionary! { "Type" => "Page", "Parent" => pages, "Contents" => content };
        dict.extend(&page);
        let page = doc.add_object(dict);
        doc.set_object(
            pages,
            dictionary! {
                "Type" => "Pages",
                "Kids" => vec![page.into()],
                "Count" => 1,
                "MediaBox" => vec![0.into(), 0.into(), 200.into(), 400.into()],
            },
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", catalog);
        (doc, page)
    }

    #[test]
    fn a_stamp_brings_what_it_needs() {
        let font = dictionary! { "Type" => "Font", "Self" => Object::Reference((50, 0)) };
        let link = dictionary! {
            "Subtype" => "Link",
            "P" => Object::Reference((2, 0)),
            "Rect" => vec![10.into(), 380.into(), 30.into(), 400.into()],
            "A" => dictionary! { "S" => "URI", "URI" => Object::string_literal("http://a") },
        };
        let inner = dictionary! {
            "Subtype" => "Link",
            "Rect" => vec![0.into(), 0.into(), 1.into(), 1.into()],
            "Dest" => vec![Object::Reference((2, 0)), "Fit".into()],
        };
        let (mut sheet, _) = document(
            "/F Tf",
            dictionary! {
                "Resources" => dictionary! {
                    "Font" => dictionary! { "F" => Object::Reference((50, 0)) },
                },
                "Annots" => vec![link.into(), inner.into()],
            },
        );
        sheet.set_object((50, 0), font);
        sheet.max_id = 50;
        let mut pdf = Vec::new();
        sheet.save_to(&mut pdf).expect("saved");

        let (mut doc, page) = document("q 2 0 0 2 0 0 cm", Dictionary::new());
        let printed = PrintedPage {
            pdf,
            scale: 0.5,
            facts: None,
            warnings: Vec::new(),
            load_error: None,
            missing_parts: Vec::new(),
        };
        let mut sheet = Sheet::load(&printed).expect("a PDF");
        assert_eq!(sheet.page_count(), 1);
        let stamp = sheet.stamp(0, &mut doc).expect("a stamp");
        assert!(sheet.stamp(1, &mut doc).is_err());
        put_on_page(&mut doc, page, &[(&stamp, 50.0)]).expect("stamped");

        let content = doc.get_page_content(page);
        let content = String::from_utf8_lossy(&content);
        let words: Vec<&str> = content.split_whitespace().collect();
        // The top of the stamp, at 400, is 50 points below that of the page.
        assert_eq!(
            words.join(" "),
            "q q 2 0 0 2 0 0 cm Q q 0.500000 0 0 0.500000 0.0000 150.0000 cm /WkStamp0 Do Q"
        );

        let dict = doc.get_dictionary(page).expect("the page");
        let form = doc
            .get_dict_in_dict(dict, b"Resources")
            .and_then(|resources| doc.get_dict_in_dict(resources, b"XObject"))
            .and_then(|forms| forms.get(b"WkStamp0"))
            .and_then(|form| doc.dereference(form)?.1.as_stream())
            .expect("the form");
        assert_eq!(form.get_plain_content().expect("content"), b"/F Tf\n");
        let font = doc
            .get_dict_in_dict(&form.dict, b"Resources")
            .and_then(|resources| doc.get_dict_in_dict(resources, b"Font"))
            .and_then(|fonts| fonts.get(b"F"))
            .and_then(Object::as_reference)
            .expect("the font");
        let itself = doc.get_dictionary(font).and_then(|font| font.get(b"Self"));
        assert_eq!(itself.and_then(Object::as_reference).ok(), Some(font));

        let links = dict.get(b"Annots").and_then(Object::as_array);
        let [link] = &links.expect("links")[..] else {
            panic!("not one link");
        };
        let link = doc.dereference(link).and_then(|(_, link)| link.as_dict());
        let link = link.expect("a link");
        assert!(!link.has(b"P"));
        let place = link.get(b"Rect").and_then(Object::as_array).expect("Rect");
        let place: Vec<f32> = place.iter().flat_map(Object::as_float).collect();
        assert_eq!(place, [5.0, 340.0, 15.0, 350.0]);
    }
}
