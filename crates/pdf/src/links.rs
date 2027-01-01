//! Writes the links that an engine does not write itself, or not well.

use lopdf::{dictionary, Document, Error, Object, ObjectId, StringFormat};
use wkhtmltopdf_core::renderer::{LinkTarget, PageFacts, RULERS};

use crate::marks::{self, place, Area, Place};
use crate::scale::{inherited, Transform};

/// Where things of a page are in the PDF that was printed of it.
pub(crate) struct Areas {
    /// Those of its headings, and then of its anchors.
    pub(crate) headings: Vec<Vec<Area>>,
    /// Those of the elements that [`LinkTarget::Element`] counts.
    pub(crate) elements: Vec<Vec<Area>>,
}

/// Write the links of a page into the PDF that was printed of it.
pub(crate) fn add_links(doc: &mut Document, facts: &PageFacts) -> Result<Areas, Error> {
    let headings = facts.headings.len() + facts.anchors.len();
    let count = headings + facts.links.len() + facts.element_count;
    let mut areas = marks::take(doc, count)?;
    let mut links = areas.split_off(headings);
    let elements = links.split_off(facts.links.len());
    write(doc, &facts.links, &links, &elements)?;
    correct_places(doc)?;
    Ok(Areas {
        headings: areas,
        elements,
    })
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
    let mut added: Vec<Vec<([f64; 4], Object)>> = vec![Vec::new(); pages.len()];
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
            if areas.iter().enumerate().any(is_in) {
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
            added[area.page].push((area.sides, doc.add_object(link).into()));
        }
    }
    for (page, added) in pages.into_iter().zip(added) {
        if added.is_empty() {
            continue;
        }
        // On macOS WebKit writes links, but not those of every page.  One that goes
        // over several lines has one area around them, and more in wrong places if
        // it has an outline.  Those that have no mark, as in frames, stay.
        let mut annotations = annotations(doc, page).unwrap_or_default();
        annotations.retain(|own| {
            let own = link_area(doc, own);
            !own.is_some_and(|own| added.iter().any(|(sides, _)| overlaps(own, *sides)))
        });
        annotations.extend(added.into_iter().map(|(_, link)| link));
        doc.get_dictionary_mut(page)?.set("Annots", annotations);
    }
    Ok(())
}

/// Put the places that names have in a document where they belong, and remove the
/// [`RULERS`] that tell how.  Without them nothing is changed.
fn correct_places(doc: &mut Document) -> Result<(), Error> {
    let Ok(places) = doc.catalog()?.get(b"Dests") else {
        return Ok(());
    };
    let (id, places) = doc.dereference(places)?;
    let mut places = places.as_dict()?.clone();
    let [Some(first), Some(second)] = RULERS.map(|name| places.remove(name.as_bytes())) else {
        return Ok(());
    };
    if let Some(correction) = take_correction(doc, &first, &second)? {
        let mut start = first;
        correction.object(&mut start);
        let page_start = named_place(&start).and_then(|(page, _)| page_start(doc, page));
        for (name, place) in places.iter_mut() {
            correction.object(place);
            // Without an element of that name these are the start of the document.
            // Versions of Chromium differ in whether that is below the margin.
            let is_top = name.is_empty() || name.eq_ignore_ascii_case(b"top");
            if let (true, Some(page_start)) = (is_top && is_same(place, &start), &page_start) {
                *place = page_start.clone();
            }
        }
    }
    match id {
        Some(id) => doc.set_object(id, places),
        None => doc.catalog_mut()?.set("Dests", places),
    }
    Ok(())
}

/// Remove the [`RULERS`], and tell from where they are and from the places that
/// their names have how to correct such places.
fn take_correction(
    doc: &mut Document,
    first: &Object,
    second: &Object,
) -> Result<Option<Transform>, Error> {
    let (Some((page, upper)), Some((other, lower))) = (named_place(first), named_place(second))
    else {
        return Ok(None);
    };
    let areas = take_rulers(doc, page)?;
    let [Some(upper_area), Some(lower_area)] = areas else {
        // The paper has hardly room for a line.
        take_rulers(doc, other)?;
        return Ok(None);
    };
    let scale = (upper_area[3] - lower_area[3]) / (upper - lower);
    let correction = Transform {
        scale,
        dx: 0.0,
        dy: upper_area[3] - upper * scale,
    };
    Ok((scale.is_finite() && scale > 0.0).then_some(correction))
}

/// The areas of the [`RULERS`] on a page, which are removed from it.
fn take_rulers(doc: &mut Document, page: ObjectId) -> Result<[Option<[f64; 4]>; 2], Error> {
    let mut areas = [None; 2];
    let mut links = annotations(doc, page).unwrap_or_default();
    links.retain(|link| {
        let name = doc.dereference(link).ok();
        let name = name.and_then(|(_, link)| link.as_dict().ok()?.get(b"Dest").ok());
        let (Some(Object::Name(name)) | Some(Object::String(name, _))) = name else {
            return true;
        };
        let ruler = RULERS.iter().position(|ruler| ruler.as_bytes() == name);
        if let Some(ruler) = ruler {
            areas[ruler] = link_area(doc, link);
        }
        ruler.is_none()
    });
    let page = doc.get_dictionary_mut(page)?;
    if links.is_empty() {
        page.remove(b"Annots");
    } else {
        page.set("Annots", links);
    }
    Ok(areas)
}

/// Whether two names stand for the same height.
fn is_same(a: &Object, b: &Object) -> bool {
    let both = named_place(a).zip(named_place(b));
    both.is_some_and(|((page, top), (other, start))| page == other && (top - start).abs() < REST)
}

/// The page and the height that a name stands for.
fn named_place(place: &Object) -> Option<(ObjectId, f64)> {
    let [page, kind, _, top, ..] = &place.as_array().ok()?[..] else {
        return None;
    };
    if kind.as_name().ok()? != b"XYZ" {
        return None;
    }
    Some((page.as_reference().ok()?, top.as_float().ok()?.into()))
}

/// What a link has to say where it leads.  `None` if that is nowhere.
fn target(
    doc: &Document,
    pages: &[ObjectId],
    link: &LinkTarget,
    elements: &[Vec<Area>],
) -> Option<(&'static str, Object)> {
    let place = match link {
        LinkTarget::Url(url) => {
            let url = Object::String(url.clone().into_bytes(), StringFormat::Literal);
            let action = dictionary! { "S" => "URI", "URI" => url };
            return Some(("A", action.into()));
        }
        LinkTarget::Top => page_start(doc, *pages.first()?),
        LinkTarget::Element(index) => destination(pages, place(elements.get(*index)?)?),
    };
    Some(("Dest", place?))
}

/// What a link has to say to lead to a place.
pub(crate) fn destination(pages: &[ObjectId], place: Place) -> Option<Object> {
    let page = *pages.get(place.page)?;
    let [left, top] = [place.left, place.top].map(|side| Object::Real(side as f32));
    Some(vec![page.into(), "XYZ".into(), left, top, Object::Null].into())
}

/// The same for the start of a page.
pub(crate) fn page_start(doc: &Document, page: ObjectId) -> Option<Object> {
    let [left, _, _, top] = page_sides(doc, page)?;
    destination(&[page], Place { page: 0, left, top })
}

/// Left, bottom, right and top of a page.
fn page_sides(doc: &Document, page: ObjectId) -> Option<[f64; 4]> {
    let paper = inherited(doc, page, b"MediaBox")?;
    let sides = paper.as_array().ok()?.iter().flat_map(Object::as_float);
    sides.map(f64::from).collect::<Vec<_>>().try_into().ok()
}

/// Where a link in a document leads.
pub(crate) enum Target<'a> {
    Url(&'a str),
    /// A place in the document.
    Place,
}

/// What to do with a link.
pub(crate) enum Change {
    Keep,
    Remove,
    /// To what [`destination`] gives.
    LeadTo(Object),
}

/// Change the links on a page.
pub(crate) fn change_links(
    doc: &mut Document,
    page: ObjectId,
    change: impl Fn(Target) -> Change,
) -> Result<(), Error> {
    let Some(links) = annotations(doc, page) else {
        return Ok(());
    };
    let mut changed = Vec::new();
    for link in links {
        let what = match link_url(doc, &link) {
            Some(url) => change(Target::Url(&url)),
            None if link_area(doc, &link).is_some() => change(Target::Place),
            // Such as a field of a form.
            None => Change::Keep,
        };
        match what {
            Change::Keep => changed.push(link),
            Change::Remove => {}
            Change::LeadTo(place) => {
                let mut dict = doc.dereference(&link)?.1.as_dict()?.clone();
                dict.remove(b"A");
                dict.set("Dest", place);
                changed.push(doc.add_object(dict).into());
            }
        }
    }
    doc.get_dictionary_mut(page)?.set("Annots", changed);
    Ok(())
}

/// The URLs that the links of a document have.
pub(crate) fn urls(doc: &Document) -> Vec<String> {
    let links = doc.page_iter().filter_map(|page| annotations(doc, page));
    let links = links.flatten();
    links.filter_map(|link| link_url(doc, &link)).collect()
}

fn link_url(doc: &Document, link: &Object) -> Option<String> {
    let link = doc.dereference(link).ok()?.1.as_dict().ok()?;
    let action = doc.dereference(link.get(b"A").ok()?).ok()?.1;
    let url = doc.dereference(action.as_dict().ok()?.get(b"URI").ok()?);
    Some(String::from_utf8_lossy(url.ok()?.1.as_str().ok()?).into_owned())
}

pub(crate) fn annotations(doc: &Document, page: ObjectId) -> Option<Vec<Object>> {
    let annotations = doc.get_dictionary(page).ok()?.get(b"Annots").ok()?;
    let (_, annotations) = doc.dereference(annotations).ok()?;
    Some(annotations.as_array().ok()?.clone())
}

/// Where an annotation is, if it is a link.
fn link_area(doc: &Document, link: &Object) -> Option<[f64; 4]> {
    let link = doc.dereference(link).ok()?.1.as_dict().ok()?;
    if link.get(b"Subtype").ok()?.as_name().ok()? != b"Link" {
        return None;
    }
    let sides = doc.dereference(link.get(b"Rect").ok()?).ok()?.1;
    let sides = sides.as_array().ok()?.iter().flat_map(Object::as_float);
    let [a, b, c, d]: [f32; 4] = sides.collect::<Vec<_>>().try_into().ok()?;
    Some([a.min(c), b.min(d), a.max(c), b.max(d)].map(f64::from))
}

/// Areas that differ by less, in points, are the same.
const REST: f64 = 0.5;

/// Whether two areas have more in common than a side.
fn overlaps(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] + REST < b[2] && b[0] + REST < a[2] && a[1] + REST < b[3] && b[1] + REST < a[3]
}

/// Whether one area is in another.
fn contains(outer: [f64; 4], inner: [f64; 4]) -> bool {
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
    fn links_without_a_mark_stay() {
        let mut doc = Document::new();
        let own = |left: i32| {
            let sides = [left, 0, left + 20, 10].map(Object::from);
            Object::from(dictionary! { "Subtype" => "Link", "Rect" => sides.to_vec() })
        };
        let pages = [
            dictionary! { "Annots" => vec![own(0), own(20)] },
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
                // Instead of the second one there.
                area(0, [20.2, 0.0, 30.0, 10.0]),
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
        let found = [first, second].map(|page| {
            let links = annotations(&doc, page).expect("links");
            let areas = links
                .iter()
                .map(|link| link_area(&doc, link).expect("Rect"));
            let areas = areas.map(|area| area.map(|side| side.round()));
            areas.collect::<Vec<_>>()
        });
        let expected = [
            vec![
                [0.0, 0.0, 20.0, 10.0],
                [20.0, 0.0, 30.0, 10.0],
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
        assert_eq!(dest(2).expect("a place"), place(first, 0.0, 400.0));
        assert_eq!(dest(3).expect("a place"), place(second, 5.0, 8.0));
        let link = link(second, 0).expect("a link");
        let action = link.get(b"A").and_then(Object::as_dict).expect("an action");
        let url = action.get(b"URI").and_then(Object::as_str);
        assert_eq!(url.expect("a URL"), b"http://a/(b)");
    }

    #[test]
    fn places_are_corrected() {
        let link = |name: &str, top: i32| {
            let sides = [30, top - 1, 31, top].map(Object::from).to_vec();
            dictionary! { "Subtype" => "Link", "Rect" => sides, "Dest" => name }
        };
        // At half of the size and 30 points below.  If the second ruler is on the
        // next page, nobody knows.  The last one is a version that has it right.
        let cases = [
            (true, [400, 396], [350.0, 400.0, 170.0]),
            (false, [400, 396], [360.0, 400.0, 0.0]),
            (true, [370, 368], [360.0, 400.0, 0.0]),
        ];
        for (is_known, [start, next], expected) in cases {
            let mut doc = Document::new();
            let pages = [doc.new_object_id(), doc.new_object_id()];
            let [first, second] = pages;
            let root = doc.new_object_id();
            let rulers = [link(RULERS[0], 370), link(RULERS[1], 368)];
            let others = [link("a", 300), link("top", 300)];
            let [upper, lower, a, top] = [&rulers[..], &others].concat().try_into().expect("four");
            let links = if is_known {
                [vec![upper, a, lower, top], vec![]]
            } else {
                [vec![upper, a, top], vec![lower]]
            };
            for (page, links) in pages.into_iter().zip(links) {
                let links: Vec<Object> = links.into_iter().map(Object::from).collect();
                let sides = [0, 0, 200, 400].map(Object::from).to_vec();
                let page_dict = dictionary! {
                    "Type" => "Page", "Parent" => root, "MediaBox" => sides, "Annots" => links,
                };
                doc.set_object(page, page_dict);
            }
            let kids = pages.map(Object::from).to_vec();
            let tree = dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 2 };
            doc.set_object(root, tree);
            let place = |page: ObjectId, top: i32| -> Object {
                vec![page.into(), "XYZ".into(), 0.into(), top.into(), 0.into()].into()
            };
            let ruler_page = if is_known { first } else { second };
            let places = doc.add_object(dictionary! {
                "a" => place(second, 360),
                "top" => place(first, start),
                "" => place(second, 0),
                RULERS[0] => place(first, start),
                RULERS[1] => place(ruler_page, next),
            });
            let catalog = dictionary! { "Type" => "Catalog", "Pages" => root, "Dests" => places };
            let catalog = doc.add_object(catalog);
            doc.trailer.set("Root", catalog);

            correct_places(&mut doc).expect("corrected");

            let links = pages.map(|page| annotations(&doc, page).unwrap_or_default().len());
            assert_eq!(links, [2, 0]);
            let places = doc.get_dictionary(places).expect("places");
            assert_eq!(places.len(), 3);
            let tops = [&b"a"[..], b"top", b""].map(|name| {
                let place = places.get(name).expect("a place");
                named_place(place).expect("a height").1
            });
            assert_eq!(tops, expected);
        }
    }
}
