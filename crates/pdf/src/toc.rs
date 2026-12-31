//! The table of contents: the outline, turned into HTML by a style sheet, and
//! links from its entries to the headings and back.

use std::collections::HashMap;

use lopdf::{dictionary, Dictionary, Document, Error, Object, ObjectId};
use wkhtmltopdf_core::renderer::ANCHOR_PREFIX;
use wkhtmltopdf_core::ConvertError;
use wkhtmltopdf_settings::{PdfObject, TableOfContent};

use crate::links::annotations;
use crate::marks::Place;
use crate::outline::Outline;
use crate::xslt::transform;

/// The style sheet of the original, as it is for these settings.  It is what
/// `--dump-default-toc-xsl` writes, for people to change and to give back with
/// `--xsl-style-sheet`.
pub fn default_toc_xsl(toc: &TableOfContent) -> String {
    let title = markup(&toc.caption_text);
    let indentation = escape(&toc.indentation);
    // The original writes six digits.
    let size = (f64::from(toc.font_scale) * 1e6).round() / 1e4;
    let line = if toc.use_dotted_lines {
        "          div {border-bottom: 1px dashed rgb(200,200,200);}\n"
    } else {
        ""
    };
    let link = if toc.forward_links {
        r#"            <xsl:if test="@link">
              <xsl:attribute name="href"><xsl:value-of select="@link"/></xsl:attribute>
            </xsl:if>
"#
    } else {
        ""
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<xsl:stylesheet version="2.0"
                xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
                xmlns:outline="http://wkhtmltopdf.org/outline"
                xmlns="http://www.w3.org/1999/xhtml">
  <xsl:output doctype-public="-//W3C//DTD XHTML 1.0 Strict//EN"
              doctype-system="http://www.w3.org/TR/xhtml1/DTD/xhtml1-transitional.dtd"
              indent="yes" />
  <xsl:template match="outline:outline">
    <html>
      <head>
        <title>{title}</title>
        <meta http-equiv="Content-Type" content="text/html; charset=utf-8" />
        <style>
          h1 {{
            text-align: center;
            font-size: 20px;
            font-family: arial;
          }}
{line}          span {{float: right;}}
          li {{list-style: none;}}
          ul {{
            font-size: 20px;
            font-family: arial;
          }}
          ul ul {{font-size: {size}%; }}
          ul {{padding-left: 0em;}}
          ul ul {{padding-left: {indentation};}}
          a {{text-decoration:none; color: black;}}
        </style>
      </head>
      <body>
        <h1>{title}</h1>
        <ul><xsl:apply-templates select="outline:item/outline:item"/></ul>
      </body>
    </html>
  </xsl:template>
  <xsl:template match="outline:item">
    <li>
      <xsl:if test="@title!=''">
        <div>
          <a>
{link}            <xsl:if test="@backLink">
              <xsl:attribute name="name"><xsl:value-of select="@backLink"/></xsl:attribute>
            </xsl:if>
            <xsl:value-of select="@title" /> 
          </a>
          <span> <xsl:value-of select="@page" /> </span>
        </div>
      </xsl:if>
      <ul>
        <xsl:comment>added to prevent self-closing tags in QtXmlPatterns</xsl:comment>
        <xsl:apply-templates select="outline:item"/>
      </ul>
    </li>
  </xsl:template>
</xsl:stylesheet>
"#
    )
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;")
}

/// The original takes the caption as a part of the style sheet, so it can have
/// tags.  What is no XML, such as a lone `&`, is text here, and leads to an empty
/// page there.
fn markup(text: &str) -> String {
    let is_xml = roxmltree::Document::parse(&format!("<a>{text}</a>")).is_ok();
    if is_xml {
        text.to_owned()
    } else {
        escape(text)
    }
}

/// The page that is the table of contents.
pub(crate) fn html(
    object: &PdfObject,
    outline: &Outline,
    page_offset: i32,
) -> Result<String, ConvertError> {
    let outline = outline.to_xml(page_offset, object.toc.depth);
    let own = object.toc_xsl.as_ref().filter(|path| !path.is_empty());
    let Some(path) = own else {
        let html = transform(&default_toc_xsl(&object.toc), &outline);
        return html.map_err(|e| {
            ConvertError::Render(format!("could not make the table of contents: {e}"))
        });
    };
    let failed = |e: String| ConvertError::Render(format!("--xsl-style-sheet {path}: {e}"));
    let style = std::fs::read_to_string(path).map_err(|e| failed(e.to_string()))?;
    transform(&style, &outline).map_err(failed)
}

/// Where a link leads.
fn destination(pages: &[ObjectId], place: Place) -> Option<Object> {
    let page = *pages.get(place.page)?;
    let [left, top] = [place.left, place.top].map(|side| Object::Real(side as f32));
    Some(vec![page.into(), "XYZ".into(), left, top, Object::Null].into())
}

/// Lead the links in tables of contents to the headings, and link these back to
/// their entries where `links_back` says so for an object.
///
/// `tocs` are the pages of the tables of contents, and `entries` the places of the
/// entries by their names, both in the whole document.
pub(crate) fn link(
    doc: &mut Document,
    outline: &Outline,
    tocs: &[usize],
    entries: &HashMap<String, Place>,
    links_back: impl Fn(usize) -> bool,
) -> Result<(), Error> {
    let pages: Vec<ObjectId> = doc.page_iter().collect();
    let headings = outline.headings();
    let mut places: HashMap<&str, Place> = HashMap::new();
    for (name, place) in entries {
        places.insert(name, *place);
    }
    for heading in &headings {
        places.insert(&heading.anchors[0], heading.place);
    }

    for page in tocs.iter().filter_map(|page| pages.get(*page)) {
        let mut links = Vec::new();
        for link in annotations(doc, *page).unwrap_or_default() {
            let Some((mut dict, name)) = read_link(doc, &link) else {
                links.push(link);
                continue;
            };
            // One that leads nowhere would name a file that is gone.
            let place = places.get(name.as_str());
            if let Some(place) = place.and_then(|place| destination(&pages, *place)) {
                dict.remove(b"A");
                dict.set("Dest", place);
                links.push(doc.add_object(dict).into());
            }
        }
        doc.get_dictionary_mut(*page)?.set("Annots", links);
    }

    let mut links_of: Vec<Vec<Object>> = vec![Vec::new(); pages.len()];
    for heading in &headings {
        let [own, entry] = heading.anchors;
        let place = entries.get(entry).filter(|_| own != entry);
        let place = place.and_then(|place| destination(&pages, *place));
        let (Some(place), true) = (place, links_back(heading.object)) else {
            continue;
        };
        let sides = heading.sides.map(|side| Object::Real(side as f32));
        let link = dictionary! {
            "Type" => "Annot",
            "Subtype" => "Link",
            "Rect" => sides.to_vec(),
            "Border" => vec![0.into(), 0.into(), 0.into()],
            "Dest" => place,
        };
        if let Some(links) = links_of.get_mut(heading.place.page) {
            links.push(doc.add_object(link).into());
        }
    }
    for (page, mut links) in pages.into_iter().zip(links_of) {
        if !links.is_empty() {
            // Below the links that are in a heading.
            links.extend(annotations(doc, page).unwrap_or_default());
            doc.get_dictionary_mut(page)?.set("Annots", links);
        }
    }
    Ok(())
}

/// A link to a heading or an entry, and the name of that.  `None` for others.
fn read_link(doc: &Document, link: &Object) -> Option<(Dictionary, String)> {
    let dict = doc.dereference(link).ok()?.1.as_dict().ok()?;
    let action = doc.dereference(dict.get(b"A").ok()?).ok()?.1;
    let url = action.as_dict().ok()?.get(b"URI").ok()?;
    let url = std::str::from_utf8(doc.dereference(url).ok()?.1.as_str().ok()?).ok()?;
    // Engines make a whole URL of it.
    let name = url.rsplit('/').next()?;
    let name = name.starts_with(ANCHOR_PREFIX).then(|| name.to_owned())?;
    Some((dict.clone(), name))
}
