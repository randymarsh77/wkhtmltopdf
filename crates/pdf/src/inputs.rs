//! Links from one input to another, which lead to its pages in the document.
//!
//! An engine prints each input on its own, and writes such a link with the URL of
//! the other input.  A name after a `#` in it has a place only if the engine was
//! asked for that name before it printed the other input.

use std::collections::{BTreeSet, HashMap};

use lopdf::{Document, Error, Object, ObjectId};
use percent_encoding::percent_decode_str;
use wkhtmltopdf_core::io::PageSource;
use wkhtmltopdf_core::renderer::ANCHOR_PREFIX;
use wkhtmltopdf_settings::PdfObject;

use crate::links::{change_links, destination, page_start, urls, Change, Target};
use crate::marks::Place;
use crate::Part;

/// A URL without its name, and the name, both as they are without encoding.
fn split(url: &str) -> (String, String) {
    let decode = |text| percent_decode_str(text).decode_utf8_lossy().into_owned();
    let (page, name) = url.split_once('#').unwrap_or((url, ""));
    (decode(page), decode(name))
}

/// The links of a document to a name in another one: URLs and names, without
/// encoding.
pub(crate) fn linked_names(doc: &Document) -> Vec<(String, String)> {
    let links = urls(doc).into_iter().map(|url| split(&url));
    links.filter(|(_, name)| !name.is_empty()).collect()
}

/// The names that the text of local files links to in others.  Scripts can add
/// more, and these may be in comments: it is only to ask an engine for them in time.
pub(crate) fn names_in_files(sources: &[Option<PageSource>]) -> BTreeSet<String> {
    let paths = sources.iter().flatten().filter_map(|s| s.input().path());
    let files = paths.filter_map(|path| std::fs::read(path).ok());
    files
        .flat_map(|html| names_in_html(&String::from_utf8_lossy(&html)))
        .collect()
}

fn names_in_html(html: &str) -> Vec<String> {
    let value = |start: usize| {
        let value = html[start..].trim_start().strip_prefix('=')?.trim_start();
        let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''));
        let (value, _) = match quote {
            Some(quote) => value[1..].split_once(quote)?,
            None => value.split_once(|c: char| c == '>' || c.is_whitespace())?,
        };
        let (page, name) = split(value);
        (!page.is_empty() && !name.is_empty()).then_some(name)
    };
    let lower = html.to_ascii_lowercase();
    let found = lower.match_indices("href");
    found
        .filter_map(|(at, href)| value(at + href.len()))
        .collect()
}

/// The inputs by their URLs.
pub(crate) struct Inputs(HashMap<String, usize>);

impl Inputs {
    /// Of two that are the same, links lead to the last one, as in the original.
    pub(crate) fn new(sources: &[Option<PageSource>], parts: &[Option<Part>]) -> Self {
        let mut inputs = HashMap::new();
        for (index, (source, part)) in sources.iter().zip(parts).enumerate() {
            if let Some(source) = source {
                inputs.insert(split(&source.input().to_url_string()).0, index);
            }
            // Where it was redirected to, or without the `..` of a path.
            if let Some(part) = part.as_ref().filter(|part| !part.url.is_empty()) {
                inputs.insert(split(&part.url).0, index);
            }
        }
        Self(inputs)
    }

    /// The names in an input that others link to, and that the engine was not
    /// asked for when it printed the input.
    pub(crate) fn missing_names(
        &self,
        input: usize,
        parts: &[Option<Part>],
        asked: &BTreeSet<String>,
    ) -> BTreeSet<String> {
        let links = parts.iter().flatten().flat_map(|part| &part.linked_names);
        links
            .filter(|(url, name)| self.0.get(url) == Some(&input) && !asked.contains(name))
            .map(|(_, name)| name.clone())
            .collect()
    }

    /// Leave out the links that the options of an object forbid.
    pub(crate) fn follow_options(
        &self,
        doc: &mut Document,
        object: &PdfObject,
    ) -> Result<(), Error> {
        if object.use_local_links && object.use_external_links {
            return Ok(());
        }
        let pages: Vec<ObjectId> = doc.page_iter().collect();
        for page in pages {
            change_links(doc, page, |target| {
                let is_local = match target {
                    Target::Place => true,
                    // An entry of a table of contents has options of its own.
                    Target::Url(url) if url.contains(ANCHOR_PREFIX) => return Change::Keep,
                    Target::Url(url) => self.0.contains_key(&split(url).0),
                };
                let is_allowed = if is_local {
                    object.use_local_links
                } else {
                    object.use_external_links
                };
                if is_allowed {
                    Change::Keep
                } else {
                    Change::Remove
                }
            })?;
        }
        Ok(())
    }
}

/// Where the inputs are in the whole document.
pub(crate) struct InputPlaces {
    inputs: Inputs,
    /// The first page of each input, and the places of names in it.
    places: Vec<(usize, HashMap<String, Place>)>,
}

impl InputPlaces {
    pub(crate) fn new(inputs: Inputs, places: Vec<(usize, HashMap<String, Place>)>) -> Self {
        Self { inputs, places }
    }

    /// Lead the links that have the URL of an input to its pages.  Those to a name
    /// that it does not have are left out, as in the original, or lead to its start
    /// if `is_lenient`.
    pub(crate) fn lead_links(&self, doc: &mut Document, is_lenient: bool) -> Result<(), Error> {
        let pages: Vec<ObjectId> = doc.page_iter().collect();
        let starts: Vec<Option<Object>> = self
            .places
            .iter()
            .map(|(first, _)| page_start(doc, *pages.get(*first)?))
            .collect();
        for page in &pages {
            change_links(doc, *page, |target| {
                let Target::Url(url) = target else {
                    return Change::Keep;
                };
                let (url, name) = split(url);
                let Some(&input) = self.inputs.0.get(&url) else {
                    return Change::Keep;
                };
                let (first, names) = &self.places[input];
                let place = names.get(&name).and_then(|place| {
                    let page = first + place.page;
                    destination(&pages, Place { page, ..*place })
                });
                // As browsers do it.
                let is_start = name.is_empty() || name.eq_ignore_ascii_case("top");
                let start = || starts[input].clone().filter(|_| is_start || is_lenient);
                place.or_else(start).map_or(Change::Remove, Change::LeadTo)
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_found_in_html() {
        let html = "<a href=b.html#one>é</a> <A HREF = 'b.html#t%77o'> <a href=\"c#caf\u{e9}\">\
                    <a href='#own'> <a href=b.html> <a href='b#'> href <a href=\"b#open";
        assert_eq!(names_in_html(html), ["one", "two", "café"]);
    }
}
