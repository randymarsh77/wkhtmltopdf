//! Writes the links that an engine did not write itself.

use lopdf::{dictionary, Document, Error, Object, ObjectId, StringFormat};
use wkhtmltopdf_core::renderer::{LinkTarget, PageFacts};

use crate::marks::{self, place, Area};
use crate::scale::inherited;

/// Write the links of a page into the PDF that was printed of it, and give the
/// areas of its headings.
pub(crate) fn add_links(doc: &mut Document, facts: &PageFacts) -> Result<Vec<Vec<Area>>, Error> {
    let (headings, links) = (facts.headings.len(), facts.links.len());
    let mut headings = marks::take(doc, headings + links + facts.element_count)?;
    let mut links = headings.split_off(facts.headings.len());
    let elements = links.split_off(facts.links.len());
    write(doc, &facts.links, &links, &elements)?;
    Ok(headings)
}

/// `areas` are those of the links, and `elements` those of the elements that
/// they lead to.
fn write(
    doc: &mut Document,
    links: &[LinkTarget],
    areas: &[Vec<Area>],
    elements: &[Vec<Area>],
) -> Result<(), Error> {
    if areas.iter().all(Vec::is_empty) {
        return Ok(());
    }
    let pages: Vec<ObjectId> = doc.page_iter().collect();
    // On macOS WebKit writes links, but not those of every page.
    let own = pages.iter().map(|page| link_areas(doc, *page));
    let own: Vec<Vec<[f64; 4]>> = own.collect();
    let mut added: Vec<Vec<Object>> = vec![Vec::new(); pages.len()];
    for (link, areas) in links.iter().zip(areas) {
        let Some((key, target)) = target(doc, &pages, link, elements) else {
            continue;
        };
        for (index, area) in areas.iter().enumerate() {
            // Such as a picture in a block.  Of two that are the same, the first
            // one stays.
            let is_in = |(other, outer): (usize, &Area)| {
                outer.page == area.page
                    && contains(outer.sides, area.sides)
                    && (other < index || !contains(area.sides, outer.sides))
            };
            let [left, bottom, right, top] = area.sides;
            let middle = [(left + right) / 2.0, (bottom + top) / 2.0];
            let middle = [middle[0], middle[1], middle[0], middle[1]];
            let mut own = own[area.page].iter();
            if areas.iter().enumerate().any(is_in) || own.any(|own| contains(*own, middle)) {
                continue;
            }
            let sides = area.sides.map(|side| Object::Real(side as f32));
            let mut link = dictionary! {
                "Type" => "Annot",
                "Subtype" => "Link",
                "Rect" => sides.to_vec(),
                "Border" => vec![0.into(), 0.into(), 0.into()],
            };
            link.set(key, target.clone());
            added[area.page].push(doc.add_object(link).into());
        }
    }
    for (page, added) in pages.into_iter().zip(added) {
        if added.is_empty() {
            continue;
        }
        let mut annotations = annotations(doc, page).unwrap_or_default();
        annotations.extend(added);
        doc.get_dictionary_mut(page)?.set("Annots", annotations);
    }
    Ok(())
}

/// What a link has to say where it leads.  `None` if that is nowhere.
fn target(
    doc: &Document,
    pages: &[ObjectId],
    link: &LinkTarget,
    elements: &[Vec<Area>],
) -> Option<(&'static str, Object)> {
    let (page, left, top) = match link {
        LinkTarget::Url(url) => {
            let url = Object::String(url.clone().into_bytes(), StringFormat::Literal);
            let action = dictionary! { "S" => "URI", "URI" => url };
            return Some(("A", action.into()));
        }
        LinkTarget::Top => {
            let page = *pages.first()?;
            let paper = inherited(doc, page, b"MediaBox")?;
            let mut sides = paper.as_array().ok()?.iter().flat_map(Object::as_float);
            (page, sides.next()?, sides.nth(2)?)
        }
        LinkTarget::Element(index) => {
            let place = place(elements.get(*index)?)?;
            let page = *pages.get(place.page)?;
            (page, place.left as f32, place.top as f32)
        }
    };
    let place = vec![page.into(), "XYZ".into(), left.into(), top.into()];
    Some(("Dest", [place, vec![Object::Null]].concat().into()))
}

fn annotations(doc: &Document, page: ObjectId) -> Option<Vec<Object>> {
    let annotations = doc.get_dictionary(page).ok()?.get(b"Annots").ok()?;
    let (_, annotations) = doc.dereference(annotations).ok()?;
    Some(annotations.as_array().ok()?.clone())
}

/// Where the links are that a page has already.
fn link_areas(doc: &Document, page: ObjectId) -> Vec<[f64; 4]> {
    let area = |link: &Object| {
        let link = doc.dereference(link).ok()?.1.as_dict().ok()?;
        if link.get(b"Subtype").ok()?.as_name().ok()? != b"Link" {
            return None;
        }
        let sides = doc.dereference(link.get(b"Rect").ok()?).ok()?.1;
        let sides = sides.as_array().ok()?.iter().flat_map(Object::as_float);
        let [a, b, c, d]: [f32; 4] = sides.collect::<Vec<_>>().try_into().ok()?;
        Some([a.min(c), b.min(d), a.max(c), b.max(d)].map(f64::from))
    };
    let annotations = annotations(doc, page).unwrap_or_default();
    annotations.iter().filter_map(area).collect()
}

/// Whether one area is in another, to a fraction of a point.
fn contains(outer: [f64; 4], inner: [f64; 4]) -> bool {
    const REST: f64 = 0.5;
    outer[0] - REST <= inner[0]
        && outer[1] - REST <= inner[1]
        && outer[2] + REST >= inner[2]
        && outer[3] + REST >= inner[3]
}

#[cfg(test)]
mod tests {
    use lopdf::Dictionary;

    use super::*;

    #[test]
    fn only_what_is_missing_is_added() {
        let mut doc = Document::new();
        let own = dictionary! {
            "Subtype" => "Link",
            "Rect" => vec![0.into(), 0.into(), 50.into(), 10.into()],
        };
        let pages = [
            dictionary! { "Annots" => vec![own.into()] },
            Dictionary::new(),
        ];
        let pages = pages.map(|mut page| {
            page.set("Type", "Page");
            page.set("MediaBox", vec![0.into(), 0.into(), 200.into(), 400.into()]);
            doc.add_object(page)
        });
        let root = doc.add_object(dictionary! {
            "Type" => "Pages",
            "Kids" => pages.map(Object::from).to_vec(),
            "Count" => 2,
        });
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => root });
        doc.trailer.set("Root", catalog);

        let area = |page, sides| Area { page, sides };
        let links = [
            LinkTarget::Url("http://a/(b)".into()),
            LinkTarget::Top,
            LinkTarget::Element(0),
            LinkTarget::Element(1),
        ];
        let areas = [
            vec![
                // The page has a link there.
                area(0, [1.0, 0.0, 30.0, 10.0]),
                area(1, [10.0, 10.0, 20.0, 20.0]),
                area(1, [0.0, 0.0, 30.0, 30.0]),
                area(1, [0.0, 0.0, 30.2, 30.0]),
            ],
            vec![area(0, [60.0, 0.0, 70.0, 10.0])],
            vec![area(0, [80.0, 0.0, 90.0, 10.0])],
            vec![area(0, [100.0, 0.0, 110.0, 10.0])],
        ];
        let elements = [vec![], vec![area(1, [5.0, 6.0, 7.0, 8.0])]];
        write(&mut doc, &links, &areas, &elements).expect("written");

        let [first, second] = pages;
        let found = [first, second].map(|page| link_areas(&doc, page));
        let expected = [
            vec![
                [0.0, 0.0, 50.0, 10.0],
                [60.0, 0.0, 70.0, 10.0],
                [100.0, 0.0, 110.0, 10.0],
            ],
            vec![[0.0, 0.0, 30.0, 30.0]],
        ];
        assert_eq!(found, expected);

        let link = |page, index: usize| {
            let link = &annotations(&doc, page).expect("links")[index];
            doc.dereference(link).expect("a link").1.as_dict().cloned()
        };
        let place = |page: ObjectId, left: f32, top: f32| {
            let place = vec![page.into(), "XYZ".into(), left.into(), top.into()];
            Object::from([place, vec![Object::Null]].concat())
        };
        let dest = |index| link(first, index).and_then(|link| link.get(b"Dest").cloned());
        assert_eq!(dest(1).expect("a place"), place(first, 0.0, 400.0));
        assert_eq!(dest(2).expect("a place"), place(second, 5.0, 8.0));
        let link = link(second, 0).expect("a link");
        let action = link.get(b"A").and_then(Object::as_dict).expect("an action");
        let url = action.get(b"URI").and_then(Object::as_str);
        assert_eq!(url.expect("a URL"), b"http://a/(b)");
    }
}
