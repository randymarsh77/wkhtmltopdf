//! PDF output for wkhtmltopdf.
//!
//! This crate implements the `Converter` trait from `wkhtmltopdf-core` to
//! produce PDF documents from HTML sources, mirroring the role of
//! `PdfConverter` in the C++ codebase.
//!
//! HTML content is fetched from each [`PdfObject`]'s `page` field (either a
//! local file path or an HTTP/HTTPS URL) and rendered to PDF pages using
//! [`printpdf`].  The pages are assembled into a single multi-page document
//! with the size, orientation, margins, compression, and metadata specified
//! in the [`PdfGlobal`] settings.

mod bands;
mod dates;
mod inputs;
mod links;
mod marks;
mod outline;
mod scale;
mod soft_masks;
mod stamp;
mod toc;
mod xslt;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{SystemTime, UNIX_EPOCH};

use lopdf::{dictionary, Document, Object};
use printpdf::{
    conformance::PdfConformance, deserialize::PdfWarnMsg, serialize::PdfSaveOptions,
    GeneratePdfOptions, PdfDocument,
};
use thiserror::Error;
use wkhtmltopdf_core::io::{temporary_page, PageSource};
use wkhtmltopdf_core::load_error::{for_empty_page, EMPTY_PAGE};
use wkhtmltopdf_core::options::{
    followed_page_options, given_options, given_page_options, ignored_option_warnings,
    partly_followed_warnings,
};
use wkhtmltopdf_core::renderer::{HtmlInput, PrintedPage, RenderError, MARK_OPACITY};
use wkhtmltopdf_core::{
    chrome_print_all_to_pdf, webkit_print_all_to_pdf, Appearance, ChromePdfOptions, ConvertError,
    Converter, FileAccess, HeadlessRenderer, LoadError, LoadErrors, PageGeometry, PageRequests,
    PageWarnings, PrintScale, PrintedPages, UserStyles, WebkitPdfOptions,
};
use wkhtmltopdf_settings::{
    ColorMode, HeaderFooter, LoadErrorHandling, LoadPage, Orientation, PageSize, PdfAConformance,
    PdfGlobal, PdfObject, PrintResolution, RenderBackend, TableOfContent, Unit, UnitReal,
};

use bands::{has_band, wants_section, HtmlBands, Printed};
use inputs::{linked_names, names_in_files, InputPlaces, Inputs};
use links::add_links;
use marks::{place, Place};
use outline::{Heading, Outline};

pub use toc::default_toc_xsl;

// ---------------------------------------------------------------------------
// Public error type
// ---------------------------------------------------------------------------

/// Errors specific to PDF conversion.
#[derive(Debug, Error)]
pub enum PdfError {
    #[error("conversion failed: {0}")]
    Conversion(#[from] ConvertError),
}

// ---------------------------------------------------------------------------
// PdfConverter
// ---------------------------------------------------------------------------

/// Converts one or more HTML pages to a PDF document.
pub struct PdfConverter {
    global: PdfGlobal,
    objects: Vec<PdfObject>,
    backend: wkhtmltopdf_settings::RenderBackend,
    page_warnings: PageWarnings,
    load_errors: LoadErrors,
    user_styles: UserStyles,
}

impl PdfConverter {
    /// Create a new `PdfConverter` with the given global settings.
    pub fn new(global: PdfGlobal) -> Self {
        Self {
            global,
            objects: Vec::new(),
            backend: wkhtmltopdf_settings::RenderBackend::default(),
            page_warnings: PageWarnings::default(),
            load_errors: LoadErrors::default(),
            user_styles: UserStyles::default(),
        }
    }

    /// Create a new `PdfConverter` that uses Chrome headless for rendering.
    pub fn with_backend(global: PdfGlobal, backend: wkhtmltopdf_settings::RenderBackend) -> Self {
        Self {
            global,
            objects: Vec::new(),
            backend,
            page_warnings: PageWarnings::default(),
            load_errors: LoadErrors::default(),
            user_styles: UserStyles::default(),
        }
    }

    /// Add a page object (HTML source) to the conversion.
    pub fn add_object(&mut self, object: PdfObject) {
        self.objects.push(object);
    }

    /// Return the global settings.
    pub fn global(&self) -> &PdfGlobal {
        &self.global
    }
}

// ---------------------------------------------------------------------------
// Browser engines
// ---------------------------------------------------------------------------

impl PdfConverter {
    /// Print every page with a browser engine, and make one document of them.
    fn convert_with_browser(&self) -> Result<Vec<u8>, ConvertError> {
        let has_page = |o: &&PdfObject| o.is_table_of_content || o.page.is_some();
        let mut objects: Vec<&PdfObject> = self.objects.iter().filter(has_page).collect();
        let bands = objects.iter().map(|object| HtmlBands::open(object));
        let mut bands = bands.collect::<Result<Vec<_>, _>>()?;
        let geometry = self.make_room(page_geometry(&self.global), &objects, &mut bands)?;
        // For the outline, for the names of sections, and for the table of contents.
        let has_bands = |o: &PdfObject| has_band(&o.header) || has_band(&o.footer);
        let needs_headings = self.global.outline
            || self.global.dump_outline.is_some()
            || objects
                .iter()
                .any(|o| o.is_table_of_content || has_bands(o));

        // All are open until the end, because one may have to be printed again.
        let open = |object: &&PdfObject| {
            let page = object.page.as_deref().unwrap_or_default();
            let source = (!object.is_table_of_content).then(|| PageSource::open(page));
            source.transpose()
        };
        let mut sources = objects.iter().map(open).collect::<Result<Vec<_>, _>>()?;

        // What links name, as far as it is known before an input is printed.
        let mut names = names_in_files(&sources);
        let mut parts = Vec::new();
        let mut asked = Vec::new();
        let mut is_skipped = Vec::new();
        let find = |object: &PdfObject, names: &BTreeSet<String>| Find {
            headings: needs_headings && object.include_in_outline,
            names: names.clone(),
        };
        for (object, source) in objects.iter().zip(&sources) {
            asked.push(names.clone());
            is_skipped.push(false);
            let Some(source) = source else {
                // A table of contents needs all others.
                parts.push(None);
                continue;
            };
            let find = find(object, &names);
            let needs_headings = find.headings;
            let Some(printed) = self.print(source.input(), object, geometry, find)? else {
                is_skipped[parts.len()] = true;
                parts.push(None);
                continue;
            };
            self.page_warnings.add(&printed.warnings);
            if needs_headings && printed.facts.is_none() {
                self.page_warnings.add_new(&[
                    "the engine did not say where the headings are, so they are missing from the \
                     outline"
                        .into(),
                ]);
            }
            if objects.len() == 1 && self.is_finished(&printed, object) {
                return Ok(printed.pdf);
            }
            let part = Part::read(printed, &geometry).map_err(failed)?;
            names.extend(part.linked_names.iter().map(|(_, name)| name.clone()));
            parts.push(Some(part));
        }

        let blank = PdfObject::default();
        if is_skipped.iter().all(|is_skipped| *is_skipped) && !objects.is_empty() {
            // As in the original, a document has a page.
            let printed = self.print_empty(&blank, geometry)?;
            parts[0] = Some(Part::read(printed, &geometry).map_err(failed)?);
            sources[0] = None;
            objects[0] = &blank;
            bands[0] = HtmlBands::open(&blank)?;
            is_skipped[0] = false;
        }
        leave_out(&mut objects, &is_skipped);
        leave_out(&mut sources, &is_skipped);
        leave_out(&mut bands, &is_skipped);
        leave_out(&mut parts, &is_skipped);
        leave_out(&mut asked, &is_skipped);

        // An input that later ones link to, by names that are only known now, has to
        // be printed again.
        let inputs = Inputs::new(&sources, &parts);
        for (index, (object, source)) in objects.iter().zip(&sources).enumerate() {
            let Some(source) = source else { continue };
            let asked = &mut asked[index];
            let missing = inputs.missing_names(index, &parts, asked);
            if missing.is_empty() {
                continue;
            }
            if !object.load.post.is_empty() {
                // Posting again could do something again.
                self.page_warnings.add_new(&[format!(
                    "links to these names in a page that was posted to are missing: {}",
                    missing.into_iter().collect::<Vec<_>>().join(", ")
                )]);
                continue;
            }
            asked.extend(missing);
            let printed =
                match self.print_with_engine(source.input(), object, geometry, find(object, asked))
                {
                    Ok(printed) => printed,
                    // What there is of it stays, without the links.
                    Err(RenderError::LoadFailed(error)) => {
                        self.load_errors.add(&error);
                        continue;
                    }
                    Err(e) => return Err(ConvertError::Render(e.to_string())),
                };
            self.add_load_errors(&printed, object);
            self.page_warnings.add_new(&printed.warnings);
            parts[index] = Some(Part::read(printed, &geometry).map_err(failed)?);
        }
        self.finish_document(parts, inputs, &geometry, &objects, &mut bands)
    }

    /// Whether there is nothing to do for the only object once it is printed.
    fn is_finished(&self, part: &PrintedPage, object: &PdfObject) -> bool {
        let global = &self.global;
        let has_metadata =
            global.document_title.is_some() || global.author.is_some() || global.subject.is_some();
        let has_bands = has_band(&object.header) || has_band(&object.footer);
        let has_all_links = object.use_local_links && object.use_external_links;
        let has_marks = part.facts.as_ref().is_some_and(|facts| facts.has_marks);
        let has_wrong_masks = self.is_from_quartz() && soft_masks::may_be_wrong(&part.pdf);
        fits(part)
            && !has_wrong_masks
            && has_all_links
            && !has_marks
            && !has_metadata
            && !has_bands
            && global.dump_outline.is_none()
    }

    /// Whether the PDF writer of macOS writes what the engine prints.
    fn is_from_quartz(&self) -> bool {
        cfg!(target_os = "macos") && self.backend == RenderBackend::Webkit
    }

    /// Print a page, or what `--load-error-handling` wants in its place if it does not
    /// load.  `None` is to leave it out.
    fn print(
        &self,
        input: &HtmlInput,
        object: &PdfObject,
        geometry: PageGeometry,
        find: Find,
    ) -> Result<Option<PrintedPage>, ConvertError> {
        let printed = match self.print_with_engine(input, object, geometry, find) {
            Ok(printed) => Ok(printed),
            Err(RenderError::LoadFailed(error)) => Err(error),
            Err(e) => return Err(ConvertError::Render(e.to_string())),
        };
        self.handle(printed, object, geometry)
    }

    /// The same for what came of a page.
    fn handle(
        &self,
        printed: Result<PrintedPage, LoadError>,
        object: &PdfObject,
        geometry: PageGeometry,
    ) -> Result<Option<PrintedPage>, ConvertError> {
        let error = match printed {
            Ok(printed) => {
                self.add_load_errors(&printed, object);
                return Ok(Some(printed));
            }
            Err(error) => error,
        };
        let handling = object.load.load_error_handling;
        if !self
            .load_errors
            .handle(&error, handling, &self.page_warnings)?
        {
            return Ok(None);
        }
        self.print_empty(object, geometry).map(Some)
    }

    /// Remember what the page is the error of, and which parts of it did not load.
    fn add_load_errors(&self, printed: &PrintedPage, object: &PdfObject) {
        if let Some(error) = &printed.load_error {
            self.load_errors.add(error);
        }
        let handling = object.load.media_load_error_handling;
        self.load_errors
            .handle_parts(&printed.missing_parts, handling, &self.page_warnings);
    }

    /// The same as [`Self::print`] for what has a place in the document whatever comes of it.
    fn print_in_place(
        &self,
        input: &HtmlInput,
        object: &PdfObject,
        geometry: PageGeometry,
        find: Find,
    ) -> Result<PrintedPage, ConvertError> {
        match self.print(input, object, geometry, find)? {
            Some(printed) => Ok(printed),
            None => self.print_empty(object, geometry),
        }
    }

    /// The same for several, which the engine loads at the same time as far as it can.
    pub(crate) fn print_all_in_place(
        &self,
        inputs: &[HtmlInput],
        object: &PdfObject,
        geometry: PageGeometry,
    ) -> Result<Vec<PrintedPage>, ConvertError> {
        let stop_at_error = object.load.load_error_handling == LoadErrorHandling::Abort;
        let find = Find::default();
        let printed = self.print_all_with_engine(inputs, object, geometry, find, stop_at_error);
        let printed = printed.map_err(|e| ConvertError::Render(e.to_string()))?;
        let printed =
            printed
                .into_iter()
                .map(|printed| match self.handle(printed, object, geometry)? {
                    Some(printed) => Ok(printed),
                    None => self.print_empty(object, geometry),
                });
        printed.collect()
    }

    /// Print an empty page in the place of one that did not load.
    fn print_empty(
        &self,
        object: &PdfObject,
        geometry: PageGeometry,
    ) -> Result<PrintedPage, ConvertError> {
        let file = temporary_page(&mut EMPTY_PAGE.as_bytes())?;
        let input = HtmlInput::File(file.to_path_buf());
        let object = PdfObject {
            load: for_empty_page(&object.load),
            ..object.clone()
        };
        self.print_with_engine(&input, &object, geometry, Find::default())
            .map_err(|e| ConvertError::Render(e.to_string()))
    }

    fn print_with_engine(
        &self,
        input: &HtmlInput,
        object: &PdfObject,
        geometry: PageGeometry,
        find: Find,
    ) -> Result<PrintedPage, RenderError> {
        let inputs = std::slice::from_ref(input);
        let mut printed = self.print_all_with_engine(inputs, object, geometry, find, true)?;
        let printed = printed.pop();
        let printed = printed.unwrap_or_else(|| unreachable!("there is one for each input"));
        printed.map_err(RenderError::LoadFailed)
    }

    /// Print pages with the same settings: see [`PrintedPages`].
    fn print_all_with_engine(
        &self,
        inputs: &[HtmlInput],
        object: &PdfObject,
        geometry: PageGeometry,
        find: Find,
        stop_at_error: bool,
    ) -> Result<PrintedPages, RenderError> {
        let (web, load) = (&object.web, &object.load);
        let scale = PrintScale::from_settings(web, load)?;
        let files = FileAccess::from_settings(load);
        let requests = PageRequests::from_settings(load);
        let appearance = Appearance::from_settings(web, load, &self.user_styles);
        // Many pages can have the same one.
        self.page_warnings.add_new(&appearance.warnings);
        match self.backend {
            RenderBackend::Chrome => chrome_print_all_to_pdf(
                inputs,
                &ChromePdfOptions {
                    geometry,
                    scale,
                    files,
                    requests,
                    appearance,
                    enable_javascript: web.enable_javascript,
                    run_scripts: load.run_script.clone(),
                    window_status: load.window_status.clone(),
                    js_delay: load.js_delay,
                    print_media_type: load.print_media_type,
                    find_headings: find.headings,
                    find_names: find.names,
                    ..Default::default()
                },
                stop_at_error,
            ),
            RenderBackend::Webkit => webkit_print_all_to_pdf(
                inputs,
                &WebkitPdfOptions {
                    geometry,
                    scale,
                    files,
                    requests,
                    appearance,
                    enable_javascript: web.enable_javascript,
                    run_scripts: load.run_script.clone(),
                    window_status: load.window_status.clone(),
                    js_delay_ms: load.js_delay,
                    print_media_type: load.print_media_type,
                    find_headings: find.headings,
                    find_names: find.names,
                },
                stop_at_error,
            ),
            RenderBackend::Qt => {
                let renderer = HeadlessRenderer {
                    find_headings: find.headings,
                    find_names: find.names,
                    appearance,
                    ..HeadlessRenderer::from_settings(web, load)?
                };
                renderer.print_all_to_pdf(inputs, &geometry, stop_at_error)
            }
            RenderBackend::Printpdf => Err(RenderError::BackendUnavailable(
                "printpdf is not a browser engine".into(),
            )),
        }
    }

    /// Make one document of what an engine printed for each object, on the paper
    /// asked for.  It printed nothing yet for a table of contents.
    fn finish_document(
        &self,
        parts: Vec<Option<Part>>,
        inputs: Inputs,
        geometry: &PageGeometry,
        objects: &[&PdfObject],
        bands: &mut [HtmlBands],
    ) -> Result<Vec<u8>, ConvertError> {
        if parts.is_empty() {
            return Err(ConvertError::Render(
                "no pages to convert: add at least one PdfObject with a page URL".into(),
            ));
        }
        let global = &self.global;
        let has_bands = |o: &&PdfObject| has_band(&o.header) || has_band(&o.footer);
        let has_bands = objects.iter().any(has_bands);

        let (parts, outline) = self.print_tocs(parts, geometry, objects)?;

        let mut documents = Vec::new();
        let mut printed = Vec::new();
        let mut entries = HashMap::new();
        let mut toc_pages = Vec::new();
        let mut first_page = 0;
        let mut places = Vec::new();
        for (mut part, object) in parts.into_iter().zip(objects) {
            inputs
                .follow_options(&mut part.doc, object)
                .map_err(failed)?;
            places.push((first_page, part.names));
            if object.is_table_of_content {
                toc_pages.extend(first_page..first_page + part.pages);
                for (name, place) in part.anchors {
                    let Some(place) = place else { continue };
                    let page = first_page + place.page;
                    // Of two tables of contents, the first one.
                    entries.entry(name).or_insert(Place { page, ..place });
                }
            }
            first_page += part.pages;
            printed.push(Printed {
                object,
                title: part.title,
                pages: part.pages,
            });
            documents.push(part.doc);
        }
        let mut doc = merge_documents(documents).map_err(failed)?;
        if !toc_pages.is_empty() {
            let links_back = |object: usize| objects[object].toc.back_links;
            toc::link(&mut doc, &outline, &toc_pages, &entries, links_back).map_err(failed)?;
        }
        let places = InputPlaces::new(inputs, places);
        places.lead_links(&mut doc, false).map_err(failed)?;
        if has_bands {
            self.add_bands(&mut doc, geometry, &printed, &outline.sections(), bands)?;
            // Nobody asked for the names that these link to.
            places.lead_links(&mut doc, true).map_err(failed)?;
        }
        self.finish_outline(&mut doc, &outline)?;
        set_metadata(&mut doc, global);
        if self.is_from_quartz() {
            let failed = soft_masks::rewrite(&mut doc).into_iter();
            let warn =
                |page| format!("masks and transparent gradients may look wrong on page {page}");
            self.page_warnings
                .add(&failed.map(warn).collect::<Vec<_>>());
        }
        // Such as links that others took the place of, which can name local files.
        doc.prune_objects();
        let mut pdf = Vec::new();
        doc.save_to(&mut pdf).map_err(ConvertError::Io)?;
        Ok(pdf)
    }

    /// Print the tables of contents, which `parts` does not have yet, and give the
    /// outline of the whole document.
    ///
    /// How many pages they have changes the numbers in them, and so does what they
    /// have in the outline themselves.  So, as in the original, they are printed
    /// until nothing changes.
    fn print_tocs(
        &self,
        mut parts: Vec<Option<Part>>,
        geometry: &PageGeometry,
        objects: &[&PdfObject],
    ) -> Result<(Vec<Part>, Outline), ConvertError> {
        // More than enough, unless a style sheet goes back and forth.
        const TRIES: usize = 8;
        let mut outline = make_outline(&parts, objects);
        let has_toc = objects.iter().any(|object| object.is_table_of_content);
        for attempt in 1..=TRIES {
            if !has_toc {
                break;
            }
            for (part, object) in parts.iter_mut().zip(objects) {
                if !object.is_table_of_content {
                    continue;
                }
                let html = toc::html(object, &outline, self.global.page_offset)?;
                let file = temporary_page(&mut html.as_bytes())?;
                let input = HtmlInput::File(file.to_path_buf());
                let find = Find {
                    headings: true,
                    ..Find::default()
                };
                let mut beside = beside_page(object);
                // No server has anything to do with it.
                beside.load.cookies.clear();
                beside.load.username = None;
                let printed = self.print_in_place(&input, &beside, *geometry, find)?;
                self.page_warnings.add_new(&printed.warnings);
                *part = Some(Part::read(printed, geometry).map_err(failed)?);
            }
            let next = make_outline(&parts, objects);
            let is_final = next.to_xml(0, u32::MAX) == outline.to_xml(0, u32::MAX);
            outline = next;
            if is_final {
                break;
            }
            if attempt == TRIES {
                self.page_warnings.add_new(&[
                    "the table of contents changes each time it is printed, so its page numbers \
                     may be wrong"
                        .into(),
                ]);
            }
        }
        Ok((parts.into_iter().flatten().collect(), outline))
    }

    /// Write the outline into the PDF and to the file, where asked for.
    fn finish_outline(&self, doc: &mut Document, outline: &Outline) -> Result<(), ConvertError> {
        let global = &self.global;
        if global.outline {
            outline
                .write(doc, global.outline_depth)
                .map_err(|e| ConvertError::Render(format!("failed to write the outline: {e}")))?;
        }
        if let Some(path) = &global.dump_outline {
            // All of it, whatever the options for the one in the PDF say.
            std::fs::write(path, outline.to_xml(global.page_offset, u32::MAX)).map_err(|e| {
                ConvertError::Render(format!("could not write the outline to {path}: {e}"))
            })?;
        }
        Ok(())
    }
}

/// The settings for what is printed for a page but is not the page: its headers and
/// footers, or a table of contents.  As in the original they do not get the scripts
/// for the page, nor do they wait for its `window.status`.
pub(crate) fn beside_page(object: &PdfObject) -> PdfObject {
    let mut object = object.clone();
    object.load.run_script.clear();
    object.load.window_status = None;
    object
}

/// Keep only those that are not skipped.
fn leave_out<T>(list: &mut Vec<T>, is_skipped: &[bool]) {
    let mut is_skipped = is_skipped.iter();
    list.retain(|_| !is_skipped.next().is_some_and(|is_skipped| *is_skipped));
}

/// What came of an object, on the paper asked for.
struct Part {
    doc: Document,
    pages: usize,
    title: String,
    headings: Vec<Heading>,
    /// The entries of a table of contents.
    anchors: Vec<(String, Option<Place>)>,
    /// As in [`PageFacts::url`](wkhtmltopdf_core::renderer::PageFacts::url), or empty.
    url: String,
    /// What others may link to, by its name.
    names: HashMap<String, Place>,
    /// The links to a name in another page: see [`inputs::linked_names`].
    linked_names: Vec<(String, String)>,
}

/// What to find on a page that an engine prints.
#[derive(Default)]
pub(crate) struct Find {
    pub(crate) headings: bool,
    /// What others link to.
    pub(crate) names: BTreeSet<String>,
}

/// Whether what was printed has the size asked for.
fn fits(part: &PrintedPage) -> bool {
    (part.scale - 1.0).abs() < 1e-6
}

fn failed(e: lopdf::Error) -> ConvertError {
    ConvertError::Render(format!("failed to put the PDF together: {e}"))
}

impl Part {
    fn read(part: PrintedPage, geometry: &PageGeometry) -> Result<Self, lopdf::Error> {
        // In whole points, as the original writes them.
        let points = |mm: f64| (mm * 72.0 / 25.4).round();
        let size = (
            points(geometry.page_width_mm),
            points(geometry.page_height_mm),
        );
        let mut doc = Document::load_mem(&part.pdf)?;
        if !fits(&part) {
            scale::scale_pages(&mut doc, part.scale, size)?;
        }
        let pages = doc.page_iter().count();
        let Some(facts) = part.facts else {
            return Ok(Self {
                pages,
                title: String::new(),
                headings: Vec::new(),
                anchors: Vec::new(),
                url: String::new(),
                names: HashMap::new(),
                linked_names: linked_names(&doc),
                doc,
            });
        };
        let areas = add_links(&mut doc, &facts)?;
        let mut names = HashMap::new();
        for (name, element) in facts.names {
            let place = areas.elements.get(element).and_then(|areas| place(areas));
            names.extend(place.map(|place| (name, place)));
        }
        let mut places = areas.headings.iter().map(|areas| place(areas));
        let headings = facts.headings.into_iter().zip(&mut places);
        let headings = headings.map(|(heading, place)| Heading {
            level: heading.level,
            text: heading.text,
            place,
            area: heading.area,
        });
        Ok(Self {
            pages,
            title: facts.title,
            headings: headings.collect(),
            anchors: facts.anchors.into_iter().zip(places).collect(),
            url: facts.url,
            names,
            linked_names: linked_names(&doc),
            doc,
        })
    }
}

/// The outline of what was printed so far.  Of a table of contents that is
/// missing, it has what there most likely will be: a page with its caption.
fn make_outline(parts: &[Option<Part>], objects: &[&PdfObject]) -> Outline {
    let mut outline = Outline::default();
    for (part, object) in parts.iter().zip(objects) {
        let caption = || object.toc.caption_text.clone();
        match part {
            // As in the original, it is always in the outline.
            Some(part) if object.is_table_of_content => {
                outline.add(caption(), part.headings.iter().cloned(), part.pages);
            }
            Some(part) if object.include_in_outline => {
                outline.add(
                    part.title.clone(),
                    part.headings.iter().cloned(),
                    part.pages,
                );
            }
            Some(part) => outline.skip(part.pages),
            None => {
                let heading = Heading {
                    level: 1,
                    text: caption(),
                    place: Some(Place::default()),
                    area: [0.0; 4],
                };
                outline.add(caption(), [heading], 1);
            }
        }
    }
    outline.name(|index| objects[index].is_table_of_content);
    outline
}

// ---------------------------------------------------------------------------
// Options the backends follow
// ---------------------------------------------------------------------------

const PAPER_SIZE: &str = "--page-size, --page-height, --page-width";

/// The options of [`PdfConverter::given_options`] that a backend follows,
/// besides those of [`followed_page_options`].
fn followed_pdf_options(backend: RenderBackend) -> &'static [&'static str] {
    match backend {
        RenderBackend::Chrome | RenderBackend::Qt | RenderBackend::Webkit => &[
            "--disable-external-links",
            "--disable-internal-links",
            "--disable-smart-shrinking",
            "--dump-outline",
            "--footer-*",
            "--header-*",
            "--margin-*",
            "--orientation",
            "--outline-depth",
            "--page-offset",
            PAPER_SIZE,
            "--print-media-type",
            "--replace",
            "--xsl-style-sheet",
            "--zoom",
            "[section], [subsection]",
        ],
        RenderBackend::Printpdf => &[
            "--dump-outline",
            "--footer-*",
            "--header-*",
            "--margin-*",
            "--no-pdf-compression",
            "--orientation",
            "--outline-depth",
            PAPER_SIZE,
            "pdf_a_conformance",
        ],
    }
}

impl PdfConverter {
    /// The options that were given and that some backend does not follow.
    fn given_options(&self) -> Vec<&'static str> {
        let g = &self.global;
        let defaults = PdfGlobal::default();
        let is_default = |margin: &UnitReal| (unit_real_to_mm(margin) - 10.0).abs() < 0.01;
        let margins = [
            g.margin.top.as_ref(),
            Some(&g.margin.right),
            g.margin.bottom.as_ref(),
            Some(&g.margin.left),
        ];
        let mut given = given_options([
            ("--cookie-jar", g.load.cookie_jar.is_some()),
            ("--copies", g.copies != 1),
            ("--dpi", g.dpi.is_some()),
            ("--dump-outline", g.dump_outline.is_some()),
            ("--grayscale", g.color_mode == ColorMode::Grayscale),
            ("--image-dpi", g.image_dpi != defaults.image_dpi),
            ("--image-quality", g.image_quality != defaults.image_quality),
            (
                "--lowquality",
                g.resolution == PrintResolution::ScreenResolution,
            ),
            ("--margin-*", !margins.into_iter().flatten().all(is_default)),
            ("--no-collate", !g.collate && g.copies > 1),
            ("--no-pdf-compression", !g.use_compression),
            ("--keep-relative-links", !g.resolve_relative_links),
            ("--orientation", g.orientation != defaults.orientation),
            ("--outline-depth", g.outline_depth != defaults.outline_depth),
            ("--page-offset", g.page_offset != 0),
            (
                PAPER_SIZE,
                g.size.page_size != defaults.size.page_size
                    || g.size.width.is_some()
                    || g.size.height.is_some(),
            ),
            ("--use-xserver", g.use_graphics),
            ("--viewport-size", g.viewport_size.is_some()),
            (
                "pdf_a_conformance",
                g.pdf_a_conformance != PdfAConformance::None,
            ),
            // A setting of the C library; the binaries have no option for it.
            (
                "resolution",
                g.resolution == PrintResolution::PrinterResolution,
            ),
        ]);

        for o in &self.objects {
            let has_style = o.is_table_of_content && o.toc_xsl.is_some();
            given.extend(has_style.then_some("--xsl-style-sheet"));
            given.extend(given_page_options(&o.web, &o.load));
            given.extend(given_options([
                ("--disable-external-links", !o.use_external_links),
                ("--disable-internal-links", !o.use_local_links),
                ("--enable-forms", o.produce_forms),
                ("--footer-*", has_band(&o.footer)),
                ("--header-*", has_band(&o.header)),
                ("--replace", !o.replacements.is_empty()),
                (
                    "[section], [subsection]",
                    wants_section(&o.header) || wants_section(&o.footer),
                ),
            ]));
        }
        given
    }
}

/// Write the title, author and subject that were given into a document.
fn set_metadata(doc: &mut Document, global: &PdfGlobal) {
    let entries: Vec<(&str, &String)> = [
        ("Title", &global.document_title),
        ("Author", &global.author),
        ("Subject", &global.subject),
    ]
    .into_iter()
    .filter_map(|(key, value)| Some((key, value.as_ref()?)))
    .collect();
    if entries.is_empty() {
        return;
    }
    let mut info = doc
        .trailer
        .get(b"Info")
        .and_then(|info| doc.dereference(info))
        .and_then(|(_, info)| info.as_dict())
        .cloned()
        .unwrap_or_default();
    for (key, value) in entries {
        info.set(key, lopdf::text_string(value));
    }
    let info = doc.add_object(info);
    doc.trailer.set("Info", info);
}

/// Append the pages of all documents to the first one, in order.
fn merge_documents(mut documents: Vec<Document>) -> Result<Document, lopdf::Error> {
    if documents.len() == 1 {
        return Ok(documents.remove(0));
    }
    let mut merged: Option<Document> = None;
    let mut page_trees = Vec::new();
    let mut page_count = 0;
    for mut doc in documents {
        page_count += doc.get_pages().len() as i64;
        if let Some(merged) = &merged {
            doc.renumber_objects_with(merged.max_id + 1);
        }
        resolve_named_destinations(&mut doc)?;
        page_trees.push(doc.catalog()?.get(b"Pages")?.as_reference()?);
        match &mut merged {
            None => merged = Some(doc),
            Some(merged) => {
                merged.max_id = doc.max_id;
                merged.objects.extend(doc.objects);
            }
        }
    }
    let mut merged = merged.unwrap_or_default();

    // A new root above the page trees, so that what pages inherit from their
    // own tree stays theirs.
    let kids = page_trees.iter().map(|id| Object::Reference(*id)).collect();
    let root = merged.add_object(dictionary! {
        "Type" => "Pages",
        "Kids" => Object::Array(kids),
        "Count" => page_count,
    });
    for id in page_trees {
        merged
            .get_object_mut(id)?
            .as_dict_mut()?
            .set("Parent", root);
    }
    merged.catalog_mut()?.set("Pages", root);
    Ok(merged)
}

/// Point links at their destination instead of naming it.  Names belong to one
/// document, and two merged documents may use the same one.
fn resolve_named_destinations(doc: &mut Document) -> Result<(), lopdf::Error> {
    let catalog = doc.catalog()?;
    let Ok(destinations) = catalog
        .get(b"Dests")
        .and_then(|dests| doc.dereference(dests))
        .and_then(|(_, dests)| dests.as_dict())
        .cloned()
    else {
        return Ok(());
    };
    let named = |target: &Object| match target {
        Object::Name(name) | Object::String(name, _) => destinations.get(name).ok().cloned(),
        _ => None,
    };
    for object in doc.objects.values_mut() {
        let Ok(link) = object.as_dict_mut() else {
            continue;
        };
        if let Some(target) = link.get(b"Dest").ok().and_then(named) {
            link.set("Dest", target);
        }
        if let Ok(action) = link.get_mut(b"A").and_then(Object::as_dict_mut) {
            if let Some(target) = action.get(b"D").ok().and_then(named) {
                action.set("D", target);
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Converter implementation
// ---------------------------------------------------------------------------

impl Converter for PdfConverter {
    fn warnings(&self) -> Vec<String> {
        let followed = [
            followed_page_options(self.backend),
            followed_pdf_options(self.backend),
        ];
        let mut warnings = ignored_option_warnings(self.given_options(), &followed);
        for object in &self.objects {
            for warning in partly_followed_warnings(self.backend, &object.load) {
                if !warnings.contains(&warning) {
                    warnings.push(warning);
                }
            }
        }
        warnings
    }

    fn page_warnings(&self) -> Vec<String> {
        self.page_warnings.to_vec()
    }

    fn load_errors(&self) -> Vec<LoadError> {
        self.load_errors.to_vec()
    }

    /// Render all added page objects to a PDF and return the raw PDF bytes.
    ///
    /// Each [`PdfObject`] whose `page` field is `Some` is fetched (from a
    /// local file or an HTTP/HTTPS URL) and rendered to one or more PDF
    /// pages.  Objects with `is_table_of_content = true` have their HTML
    /// auto-generated from the headings found in the other page objects.
    /// The resulting pages are assembled into a single document with the
    /// settings from [`PdfGlobal`].
    fn convert(&self) -> Result<Vec<u8>, ConvertError> {
        self.page_warnings.clear();
        self.load_errors.clear();
        self.user_styles.clear();

        // -----------------------------------------------------------------------
        // Browser-based backends: delegate PDF generation to an external engine.
        // -----------------------------------------------------------------------
        if self.backend != RenderBackend::Printpdf {
            return self.convert_with_browser();
        }

        // -----------------------------------------------------------------------
        // printpdf backend: pure-Rust HTML→PDF rendering
        // -----------------------------------------------------------------------

        // Determine page dimensions in mm, accounting for orientation.
        let (page_w, page_h) = page_dimensions_mm(&self.global);

        // Build rendering options.
        let opts = GeneratePdfOptions {
            page_width: Some(page_w),
            page_height: Some(page_h),
            margin_top: Some(margin_mm(&self.global.margin.top)),
            margin_right: Some(unit_real_to_mm(&self.global.margin.right)),
            margin_bottom: Some(margin_mm(&self.global.margin.bottom)),
            margin_left: Some(unit_real_to_mm(&self.global.margin.left)),
            ..Default::default()
        };

        // Shared template context for all page objects.
        let date = current_date_string();
        let title = self.global.document_title.clone().unwrap_or_default();

        // -----------------------------------------------------------------------
        // TOC support: pre-fetch HTML and collect headings from non-TOC objects.
        // -----------------------------------------------------------------------
        let has_toc = self.objects.iter().any(|o| o.is_table_of_content);
        if has_toc {
            self.page_warnings
                .add_new(&["the table of contents has no page numbers with this backend".into()]);
        }

        // Find TOC settings from the first TOC object (used for back-link injection).
        let toc_settings = self
            .objects
            .iter()
            .find(|o| o.is_table_of_content)
            .map(|o| &o.toc);
        let toc_depth = toc_settings.map(|t| t.depth).unwrap_or(3);
        let needs_back_links = toc_settings.map(|t| t.back_links).unwrap_or(false);

        // Pre-fetch HTML for all page objects (non-TOC only); TOC objects get None.
        let mut fetched: Vec<Option<String>> = Vec::new();
        for object in &self.objects {
            if object.is_table_of_content {
                fetched.push(None);
            } else if let Some(ref src) = object.page {
                fetched.push(Some(fetch_html(src, &object.load)?));
            } else {
                fetched.push(None);
            }
        }

        // Collect headings from all non-TOC pages.
        let all_headings: Vec<HeadingEntry> = if has_toc {
            self.objects
                .iter()
                .zip(&fetched)
                .filter(|(object, _)| object.include_in_outline)
                .filter_map(|(_, html)| html.as_ref())
                .flat_map(|html| extract_headings(html, toc_depth))
                .collect()
        } else {
            Vec::new()
        };

        // Render each page object, and remember its title, its headings and how
        // many pages it has for the outline.
        let mut combined: Option<PdfDocument> = None;
        let mut rendered: Vec<(&PdfObject, String, Vec<HeadingEntry>, usize)> = Vec::new();
        let mut heading_count = 0;
        let needs_headings = self.global.outline || self.global.dump_outline.is_some();

        for (object, pre_html) in self.objects.iter().zip(fetched.iter()) {
            let html = if object.is_table_of_content {
                // Generate the TOC HTML from the collected headings.
                generate_toc_html(&all_headings, &object.toc)
            } else {
                match pre_html {
                    Some(h) => {
                        if has_toc && needs_back_links && object.include_in_outline {
                            inject_heading_anchors(h, &all_headings, toc_depth)
                        } else {
                            h.clone()
                        }
                    }
                    None => continue,
                }
            };

            let page_src = object.page.as_deref().unwrap_or("<toc>");
            let title_of_page = if object.is_table_of_content {
                object.toc.caption_text.clone()
            } else {
                html_title(&html)
            };
            let headings = if needs_headings && object.include_in_outline {
                extract_headings(&html, 6)
            } else {
                Vec::new()
            };
            let html = if headings.is_empty() {
                html
            } else {
                mark_headings(&html, heading_count)
            };
            heading_count += headings.len();

            // Inject header/footer bands if any settings are active.
            let header_band =
                build_band_html(&object.header, true, &date, &title, page_src, &object.load)?;
            let footer_band =
                build_band_html(&object.footer, false, &date, &title, page_src, &object.load)?;
            let html = if !header_band.is_empty() || !footer_band.is_empty() {
                inject_header_footer(
                    &html,
                    &header_band,
                    &footer_band,
                    object.header.spacing,
                    object.footer.spacing,
                )
            } else {
                html
            };

            let mut warnings = Vec::new();
            let doc = PdfDocument::from_html(
                &html,
                &BTreeMap::new(),
                &BTreeMap::new(),
                &opts,
                &mut warnings,
            )
            .map_err(ConvertError::Render)?;
            rendered.push((object, title_of_page, headings, doc.page_count()));

            match combined.take() {
                None => combined = Some(doc),
                Some(mut existing) => {
                    existing.append_document(doc);
                    combined = Some(existing);
                }
            }
        }

        let mut doc = combined.ok_or_else(|| {
            ConvertError::Render(
                "no pages to convert: add at least one PdfObject with a page URL".into(),
            )
        })?;

        // Apply document metadata.
        doc.metadata.info.document_title = self.global.document_title.clone().unwrap_or_default();
        doc.metadata.info.author = self.global.author.clone().unwrap_or_default();
        doc.metadata.info.subject = self.global.subject.clone().unwrap_or_default();

        // Apply PDF/A conformance.
        doc.metadata.info.conformance =
            pdf_a_conformance_to_printpdf(self.global.pdf_a_conformance);

        // Serialize to bytes with optional stream compression.
        let save_opts = PdfSaveOptions {
            optimize: self.global.use_compression,
            subset_fonts: true,
            secure: false,
            image_optimization: None,
        };
        let mut save_warnings: Vec<PdfWarnMsg> = Vec::new();
        let pdf_bytes = doc.save(&save_opts, &mut save_warnings);

        // printpdf can only write a flat outline, so read the PDF again.
        if heading_count == 0 && self.global.dump_outline.is_none() {
            return Ok(pdf_bytes);
        }
        let failed = |e| ConvertError::Render(format!("failed to read the PDF again: {e}"));
        let mut doc = Document::load_mem(&pdf_bytes).map_err(failed)?;
        let areas = marks::take(&mut doc, heading_count).map_err(failed)?;
        let mut places = areas.iter().map(|areas| place(areas));
        let mut outline = Outline::default();
        let mut first_page = 0;
        let is_toc: Vec<bool> = rendered
            .iter()
            .map(|part| part.0.is_table_of_content)
            .collect();
        for (object, title, headings, pages) in rendered {
            if object.include_in_outline {
                let places = places.by_ref().map(|place| {
                    let place = place?;
                    let page = place.page - first_page;
                    Some(Place { page, ..place })
                });
                let headings = headings.into_iter().zip(places);
                let headings = headings.map(|(heading, place)| Heading {
                    level: heading.level,
                    text: heading.text,
                    place,
                    area: [0.0; 4],
                });
                outline.add(title, headings, pages);
            } else {
                outline.skip(pages);
            }
            first_page += pages;
        }
        outline.name(|index| is_toc[index]);
        self.finish_outline(&mut doc, &outline)?;
        let mut pdf = Vec::new();
        doc.save_to(&mut pdf).map_err(ConvertError::Io)?;
        Ok(pdf)
    }
}

// ---------------------------------------------------------------------------
// Helper functions
// ---------------------------------------------------------------------------

/// Validate that a local file path does not contain path traversal components.
///
/// Returns an error if the path contains any `..` (parent-directory) component,
/// which could be used to escape the intended working directory.
fn validate_local_path(path: &str) -> Result<(), ConvertError> {
    use std::path::{Component, Path};
    for component in Path::new(path).components() {
        if matches!(component, Component::ParentDir) {
            return Err(ConvertError::Render(format!(
                "path traversal detected in file path: {path}"
            )));
        }
    }
    Ok(())
}

/// Fetch HTML content from a local file path, an HTTP/HTTPS URL or stdin (`-`),
/// applying the per-page network settings (proxy, auth, cookies, headers,
/// SSL verification).
fn fetch_html(source: &str, load: &LoadPage) -> Result<String, ConvertError> {
    if source.starts_with("http://") || source.starts_with("https://") {
        let agent = wkhtmltopdf_core::http::agent(load).map_err(ConvertError::Render)?;
        let mut request = agent.get(source);

        // Custom HTTP headers.
        for (name, value) in &load.custom_headers {
            request = request.header(name.as_str(), value.as_str());
        }

        // HTTP Basic authentication.
        if let (Some(user), Some(pass)) = (&load.username, &load.password) {
            use base64::Engine as _;
            let credentials =
                base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
            request = request.header("Authorization", &format!("Basic {credentials}"));
        }

        // Cookies.
        if !load.cookies.is_empty() {
            let cookie_header = load
                .cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; ");
            request = request.header("Cookie", &cookie_header);
        }

        let mut response = request
            .call()
            .map_err(|e| ConvertError::Render(format!("HTTP request failed: {e}")))?;
        response
            .body_mut()
            .read_to_string()
            .map_err(|e| ConvertError::Render(format!("failed to read HTTP response: {e}")))
    } else if source == "-" {
        std::io::read_to_string(std::io::stdin()).map_err(ConvertError::Io)
    } else {
        validate_local_path(source)?;
        std::fs::read_to_string(source).map_err(ConvertError::Io)
    }
}

/// The paper and its margins.
fn page_geometry(global: &PdfGlobal) -> PageGeometry {
    let (page_width, page_height) = page_dimensions_mm(global);
    let margin = &global.margin;
    PageGeometry {
        page_width_mm: page_width.into(),
        page_height_mm: page_height.into(),
        margin_top_mm: margin_mm(&margin.top).into(),
        margin_right_mm: unit_real_to_mm(&margin.right).into(),
        margin_bottom_mm: margin_mm(&margin.bottom).into(),
        margin_left_mm: unit_real_to_mm(&margin.left).into(),
    }
}

/// Return the page width and height in millimetres, swapping the axes when
/// the orientation is `Landscape`.
fn page_dimensions_mm(global: &PdfGlobal) -> (f32, f32) {
    let (w, h) = named_page_size_mm(global);
    match global.orientation {
        Orientation::Portrait => (w, h),
        Orientation::Landscape => (h, w),
    }
}

/// Return the (width, height) in mm for the named page size, or the custom
/// dimensions when `PageSize::Custom` is selected.
fn named_page_size_mm(global: &PdfGlobal) -> (f32, f32) {
    // If the caller has supplied explicit custom dimensions, honour them.
    if let (Some(w), Some(h)) = (&global.size.width, &global.size.height) {
        return (unit_real_to_mm(w), unit_real_to_mm(h));
    }

    // Standard ISO/ANSI paper sizes (portrait, width × height in mm).
    match global.size.page_size {
        PageSize::A0 => (841.0, 1189.0),
        PageSize::A1 => (594.0, 841.0),
        PageSize::A2 => (420.0, 594.0),
        PageSize::A3 => (297.0, 420.0),
        PageSize::A4 => (210.0, 297.0),
        PageSize::A5 => (148.0, 210.0),
        PageSize::A6 => (105.0, 148.0),
        PageSize::A7 => (74.0, 105.0),
        PageSize::A8 => (52.0, 74.0),
        PageSize::A9 => (37.0, 52.0),
        PageSize::B0 => (1000.0, 1414.0),
        PageSize::B1 => (707.0, 1000.0),
        PageSize::B2 => (500.0, 707.0),
        PageSize::B3 => (353.0, 500.0),
        PageSize::B4 => (250.0, 353.0),
        PageSize::B5 => (176.0, 250.0),
        PageSize::B6 => (125.0, 176.0),
        PageSize::B7 => (88.0, 125.0),
        PageSize::B8 => (62.0, 88.0),
        PageSize::B9 => (44.0, 62.0),
        PageSize::B10 => (31.0, 44.0),
        PageSize::Letter => (215.9, 279.4),
        PageSize::Legal => (215.9, 355.6),
        PageSize::C5E => (163.0, 229.0),
        PageSize::Comm10E => (105.0, 241.0),
        PageSize::DLE => (110.0, 220.0),
        // What Qt, and so the original, calls by these names.
        PageSize::Executive => (190.5, 254.0),
        PageSize::Folio => (210.0, 330.0),
        PageSize::Tabloid => (279.4, 431.8),
        PageSize::Ledger => (431.8, 279.4),
        // Custom without explicit dimensions defaults to A4.
        PageSize::Custom => (210.0, 297.0),
    }
}

/// A margin in millimetres, or that of the original if none is given.
fn margin_mm(margin: &Option<UnitReal>) -> f32 {
    margin.as_ref().map_or(10.0, unit_real_to_mm)
}

/// Convert a [`UnitReal`] length to millimetres.
fn unit_real_to_mm(ur: &UnitReal) -> f32 {
    let v = ur.value as f32;
    match ur.unit {
        Unit::Millimeter => v,
        Unit::Centimeter => v * 10.0,
        Unit::Inch => v * 25.4,
        Unit::Point => v * (25.4 / 72.0),
        Unit::Pica => v * (25.4 / 6.0),
        // Pixels are device-dependent; use 96 dpi as a reasonable default.
        Unit::Pixel => v * (25.4 / 96.0),
    }
}

/// Map our [`PdfAConformance`] enum to printpdf's [`PdfConformance`].
fn pdf_a_conformance_to_printpdf(conformance: PdfAConformance) -> PdfConformance {
    match conformance {
        PdfAConformance::None => {
            PdfConformance::Custom(printpdf::conformance::CustomPdfConformance::default())
        }
        PdfAConformance::A1b => PdfConformance::A1B_2005_PDF_1_4,
        PdfAConformance::A2b => PdfConformance::A2B_2011_PDF_1_7,
        PdfAConformance::A3b => PdfConformance::A3_2012_PDF_1_7,
    }
}

// ---------------------------------------------------------------------------
// Header / footer rendering helpers
// ---------------------------------------------------------------------------

/// Return the current date formatted as `YYYY-MM-DD` (UTC) using only `std`.
fn current_date_string() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    // Gregorian calendar conversion from Unix timestamp (UTC).
    let mut days = secs / 86400;
    let mut year = 1970u32;
    loop {
        let days_in_year: u64 = if is_leap_year(year) { 366 } else { 365 };
        if days < days_in_year {
            break;
        }
        days -= days_in_year;
        year += 1;
    }
    let month_days: [u64; 12] = [
        31,
        if is_leap_year(year) { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let mut month = 1u32;
    for &md in &month_days {
        if days < md {
            break;
        }
        days -= md;
        month += 1;
    }
    let day = days + 1;
    format!("{year:04}-{month:02}-{day:02}")
}

fn is_leap_year(year: u32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

/// Substitute template variables in a header/footer text string.
///
/// The following variables are recognised:
///
/// | Variable   | Replacement                                          |
/// |------------|------------------------------------------------------|
/// | `[page]`   | A CSS-counter `<span>` (rendered as current page #). |
/// | `[toPage]` | A CSS-counter `<span>` (rendered as total pages).    |
/// | `[date]`   | Current date in `YYYY-MM-DD` format.                 |
/// | `[title]`  | The document title from [`PdfGlobal`].               |
/// | `[url]`    | The URL/path of the page being rendered.             |
pub fn substitute_vars(text: &str, date: &str, title: &str, url: &str) -> String {
    text.replace("[page]", "<span class='_wk_page'></span>")
        .replace("[toPage]", "<span class='_wk_topage'></span>")
        .replace("[date]", date)
        .replace("[title]", title)
        .replace("[url]", url)
}

/// Build the HTML fragment for a header or footer band.
///
/// Returns an empty string when the band has no visible content (no text,
/// no HTML URL, and no separator line).
pub fn build_band_html(
    hf: &HeaderFooter,
    is_header: bool,
    date: &str,
    title: &str,
    url: &str,
    load: &LoadPage,
) -> Result<String, ConvertError> {
    let has_text = hf.left.is_some() || hf.center.is_some() || hf.right.is_some();
    let has_html = hf.html_url.is_some();

    if !has_text && !has_html && !hf.line {
        return Ok(String::new());
    }

    let position = if is_header { "top:0" } else { "bottom:0" };
    let border = if hf.line {
        if is_header {
            "border-bottom:1px solid black;"
        } else {
            "border-top:1px solid black;"
        }
    } else {
        ""
    };

    let band_html = if let Some(ref html_url) = hf.html_url {
        // Fetch the HTML-based header/footer, apply variable substitution.
        let raw = fetch_html(html_url, load)?;
        substitute_vars(&raw, date, title, url)
    } else {
        let left = substitute_vars(hf.left.as_deref().unwrap_or(""), date, title, url);
        let center = substitute_vars(hf.center.as_deref().unwrap_or(""), date, title, url);
        let right = substitute_vars(hf.right.as_deref().unwrap_or(""), date, title, url);
        format!(
            "<div style=\"display:flex;justify-content:space-between;width:100%;\">\
             <span style=\"text-align:left;\">{left}</span>\
             <span style=\"flex:1;text-align:center;\">{center}</span>\
             <span style=\"text-align:right;\">{right}</span>\
             </div>"
        )
    };

    Ok(format!(
        "<div class=\"_wk_band\" style=\"position:fixed;left:0;right:0;{position};\
         {border}font-family:{font};font-size:{size}pt;\
         padding:1mm 5mm;box-sizing:border-box;\">{inner}</div>",
        font = hf.font_name,
        size = hf.font_size,
        inner = band_html,
    ))
}

/// Inject header and footer bands into an HTML document.
///
/// The bands are rendered as `position:fixed` elements so they appear on
/// every printed page.  Body margins are extended by `header_spacing` and
/// `footer_spacing` millimetres respectively to prevent content from being
/// obscured by the bands.
pub fn inject_header_footer(
    html: &str,
    header_band: &str,
    footer_band: &str,
    header_spacing: f32,
    footer_spacing: f32,
) -> String {
    if header_band.is_empty() && footer_band.is_empty() {
        return html.to_string();
    }

    // Estimate a reasonable band height so the body margin clears the band.
    // 8 mm comfortably fits a single text line at the default 12 pt font size
    // (~4.2 mm cap-height + padding).  The caller can widen it via `*_spacing`.
    const BAND_HEIGHT_MM: f32 = 8.0;
    let top_margin = if header_band.is_empty() {
        0.0
    } else {
        BAND_HEIGHT_MM + header_spacing
    };
    let bottom_margin = if footer_band.is_empty() {
        0.0
    } else {
        BAND_HEIGHT_MM + footer_spacing
    };

    let extra = format!(
        "<style>\
         ._wk_page::before{{content:counter(page);}}\
         ._wk_topage::before{{content:counter(pages);}}\
         @page{{counter-increment:page;}}\
         body{{margin-top:{top_margin}mm!important;margin-bottom:{bottom_margin}mm!important;}}\
         </style>\
         {header_band}{footer_band}"
    );

    // Inject immediately after the opening <body …> tag when present.
    if let Some(body_start) = html.find("<body") {
        if let Some(tag_end) = html[body_start..].find('>') {
            let insert_at = body_start + tag_end + 1;
            let mut result = html.to_string();
            result.insert_str(insert_at, &extra);
            return result;
        }
    }

    // Fallback: prepend before </body> if present.
    if let Some(pos) = html.find("</body>") {
        let mut result = html.to_string();
        result.insert_str(pos, &extra);
        return result;
    }

    // Last resort: wrap the whole content.
    format!("<html><head></head><body>{extra}{html}</body></html>")
}

// ---------------------------------------------------------------------------
// TOC generation helpers
// ---------------------------------------------------------------------------

/// A single heading entry extracted from an HTML document.
#[derive(Debug, Clone)]
pub struct HeadingEntry {
    /// Heading level (1 = `<h1>`, 2 = `<h2>`, …, 6 = `<h6>`).
    pub level: u32,
    /// Plain-text content of the heading.
    pub text: String,
    /// Anchor id used for linking (either from an existing `id=""` attribute
    /// or auto-generated from the heading text).
    pub anchor: String,
}

/// Precomputed lowercase opening-tag prefixes for h1…h6 (index 0 = h1).
const HEADING_OPEN_TAGS: [&str; 6] = ["<h1", "<h2", "<h3", "<h4", "<h5", "<h6"];

/// Precomputed lowercase closing tags for h1…h6 (index 0 = h1).
const HEADING_CLOSE_TAGS: [&str; 6] = ["</h1>", "</h2>", "</h3>", "</h4>", "</h5>", "</h6>"];

/// Extract heading elements from `html` up to `max_depth` levels (1–6).
///
/// Headings are returned in document order.  If a heading tag already has
/// an `id` attribute, that value is used as the anchor; otherwise a
/// URL-safe slug is derived from the heading text and made unique within
/// the returned list.
pub fn extract_headings(html: &str, max_depth: u32) -> Vec<HeadingEntry> {
    scan_headings(html, max_depth).0
}

/// The same, with the places in `html` where their contents start.
fn scan_headings(html: &str, max_depth: u32) -> (Vec<HeadingEntry>, Vec<usize>) {
    let mut entries: Vec<HeadingEntry> = Vec::new();
    let mut starts = Vec::new();
    let lower = html.to_ascii_lowercase();
    let max_depth = (max_depth.min(6)) as usize;
    let mut pos = 0;

    while pos < lower.len() {
        // Find the earliest heading tag (h1…h{max_depth}) starting at `pos`.
        let mut best: Option<(usize, usize)> = None;
        for (idx, tag) in HEADING_OPEN_TAGS.iter().enumerate().take(max_depth) {
            if let Some(rel) = lower[pos..].find(tag) {
                let abs = pos + rel;
                // The character immediately after the tag name must be a
                // delimiter (space, '>', newline) to avoid matching e.g. <h10>.
                let after = lower.as_bytes().get(abs + tag.len()).copied();
                if matches!(
                    after,
                    Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r') | None
                ) && best.map_or(true, |(bp, _)| abs < bp)
                {
                    best = Some((abs, idx));
                }
            }
        }

        let (tag_start, idx) = match best {
            Some(b) => b,
            None => break,
        };
        let level = (idx + 1) as u32;

        // Find the end of the opening tag.
        let gt_rel = match lower[tag_start..].find('>') {
            Some(o) => o,
            None => break,
        };
        let tag_end = tag_start + gt_rel;
        let opening_tag = &html[tag_start..=tag_end];

        // Find the closing tag and extract inner HTML.
        let close_tag = HEADING_CLOSE_TAGS[idx];
        let content_start = tag_end + 1;
        if let Some(close_rel) = lower[content_start..].find(close_tag) {
            let content_end = content_start + close_rel;
            let inner = &html[content_start..content_end];
            let text = strip_html_tags(inner).trim().to_string();

            if !text.is_empty() {
                let anchor = extract_id_attr(opening_tag)
                    .unwrap_or_else(|| make_unique_anchor(&slugify_text(&text), &entries));
                entries.push(HeadingEntry {
                    level,
                    text,
                    anchor,
                });
                starts.push(content_start);
            }

            pos = content_end + close_tag.len();
        } else {
            pos = tag_start + 1;
        }
    }

    (entries, starts)
}

/// Precomputed lowercase tag names for h1…h6 (index 0 = h1), used when
/// scanning for heading open-tags without the leading '<'.
const HEADING_TAG_NAMES: [&str; 6] = ["h1", "h2", "h3", "h4", "h5", "h6"];

/// Inject `id` attributes into heading tags (up to `max_depth`) that do not
/// already have one, using the anchors from `headings` (in document order).
///
/// This ensures that TOC forward-links (`href="#anchor"`) resolve correctly
/// when the TOC and the content are rendered together.
pub fn inject_heading_anchors(html: &str, headings: &[HeadingEntry], max_depth: u32) -> String {
    if headings.is_empty() {
        return html.to_string();
    }

    let lower = html.to_ascii_lowercase();
    let max_depth = (max_depth.min(6)) as usize;
    let mut result = String::with_capacity(html.len() + headings.len() * 24);
    let mut src_pos = 0;
    let mut entry_idx = 0;

    while src_pos < lower.len() && entry_idx < headings.len() {
        // Find the next '<'.
        let rel_lt = match lower[src_pos..].find('<') {
            Some(o) => o,
            None => break,
        };
        let abs_lt = src_pos + rel_lt;

        // Determine whether this '<' opens a heading tag h1…h{max_depth}.
        let mut found_level: Option<u32> = None;
        for (idx, tag_name) in HEADING_TAG_NAMES.iter().enumerate().take(max_depth) {
            let tag_end = abs_lt + 1 + tag_name.len();
            if tag_end <= lower.len() && &lower[abs_lt + 1..tag_end] == *tag_name {
                let after = lower.as_bytes().get(tag_end).copied();
                if matches!(
                    after,
                    Some(b'>') | Some(b' ') | Some(b'\t') | Some(b'\n') | Some(b'\r') | None
                ) {
                    found_level = Some((idx + 1) as u32);
                    break;
                }
            }
        }

        if let Some(_level) = found_level {
            // Find end of the opening tag.
            let rel_gt = match lower[abs_lt..].find('>') {
                Some(o) => o,
                None => break,
            };
            let abs_gt = abs_lt + rel_gt;
            let opening_tag = &html[abs_lt..=abs_gt];

            // Flush content before this tag.
            result.push_str(&html[src_pos..abs_lt]);

            // Inject `id` only when the tag has none yet.
            if extract_id_attr(opening_tag).is_none() {
                // Push everything up to (not including) the closing '>'.
                result.push_str(&html[abs_lt..abs_gt]);
                result.push_str(" id=\"");
                result.push_str(&headings[entry_idx].anchor);
                result.push_str("\">");
            } else {
                result.push_str(opening_tag);
            }

            src_pos = abs_gt + 1;
            entry_idx += 1;
        } else {
            // Not a heading tag – copy the '<' and advance.
            result.push_str(&html[src_pos..=abs_lt]);
            src_pos = abs_lt + 1;
        }
    }

    // Flush any remaining content.
    result.push_str(&html[src_pos..]);
    result
}

/// Generate a self-contained HTML page that renders as a Table of Contents.
///
/// Each entry in `headings` becomes one row with the heading text, an
/// optional dotted fill line, and an indented layout based on the heading
/// level.  When `toc.forward_links` is `true` each entry is wrapped in an
/// `<a href="#anchor">` link.
pub fn generate_toc_html(headings: &[HeadingEntry], toc: &TableOfContent) -> String {
    let indent_per_level: f32 = toc
        .indentation
        .trim_end_matches("em")
        .parse()
        .unwrap_or(1.0);

    let mut rows = String::new();
    for entry in headings {
        let indent = (entry.level.saturating_sub(1) as f32) * indent_per_level;
        // font_scale is applied once per level below h1.
        let scale = toc.font_scale.powi(entry.level.saturating_sub(1) as i32);

        let text_html = escape_html(&entry.text);
        let content = if toc.forward_links {
            format!(
                "<a href=\"#{anchor}\">{text}</a>",
                anchor = escape_html_attr(&entry.anchor),
                text = text_html,
            )
        } else {
            text_html
        };

        let dot_style = if toc.use_dotted_lines {
            ""
        } else {
            "visibility:hidden;"
        };
        rows.push_str(&format!(
            "<div class=\"_wk_toc_row\" style=\"margin-left:{indent:.2}em;font-size:{scale:.3}em;\">\
             <span class=\"_wk_toc_text\">{content}</span>\
             <span class=\"_wk_toc_dots\" style=\"{dot_style}\"></span>\
             </div>\n",
        ));
    }

    format!(
        "<!DOCTYPE html>\
         <html><head><meta charset=\"UTF-8\"><style>\
         body{{font-family:serif;margin:2em;}}\
         h1._wk_toc_title{{text-align:center;font-size:1.4em;margin-bottom:1em;}}\
         ._wk_toc_row{{display:flex;align-items:baseline;margin-bottom:0.3em;}}\
         ._wk_toc_text{{white-space:nowrap;}}\
         ._wk_toc_dots{{flex:1;border-bottom:1px dotted #000;margin:0 0.3em 0.15em;}}\
         a{{color:inherit;text-decoration:none;}}\
         </style></head><body>\
         <h1 class=\"_wk_toc_title\" id=\"_wk_toc\">{title}</h1>\
         {rows}\
         </body></html>",
        title = escape_html(&toc.caption_text),
        rows = rows,
    )
}

// ---------------------------------------------------------------------------
// TOC generation internal helpers
// ---------------------------------------------------------------------------

/// Strip HTML tags from a string, returning plain text.
fn strip_html_tags(html: &str) -> String {
    let mut result = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => result.push(ch),
            _ => {}
        }
    }
    // The last one last, so that what it leaves is not read again.
    for (entity, character) in [
        ("&nbsp;", " "),
        ("&lt;", "<"),
        ("&gt;", ">"),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&amp;", "&"),
    ] {
        result = result.replace(entity, character);
    }
    result
}

/// Extract the value of the `id` attribute from an HTML opening-tag string.
fn extract_id_attr(tag: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let id_pos = lower.find("id=")?;
    let rest = &tag[id_pos + 3..];
    let value = if let Some(inner) = rest.strip_prefix('"') {
        let end = inner.find('"').unwrap_or(inner.len());
        &inner[..end]
    } else if let Some(inner) = rest.strip_prefix('\'') {
        let end = inner.find('\'').unwrap_or(inner.len());
        &inner[..end]
    } else {
        let end = rest
            .find(|c: char| c.is_ascii_whitespace() || c == '>')
            .unwrap_or(rest.len());
        &rest[..end]
    };
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

/// Convert heading text to a URL-safe slug (lowercase, hyphens).
fn slugify_text(text: &str) -> String {
    let raw: String = text
        .chars()
        .map(|c| {
            if c.is_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    // Collapse consecutive hyphens and strip leading/trailing ones.
    let slug = raw
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if slug.is_empty() {
        "heading".to_string()
    } else {
        slug
    }
}

/// Return a slug that is unique among the anchors already in `existing`.
fn make_unique_anchor(base: &str, existing: &[HeadingEntry]) -> String {
    if !existing.iter().any(|e| e.anchor == base) {
        return base.to_string();
    }
    let mut i = 2usize;
    loop {
        let candidate = format!("{}-{}", base, i);
        if !existing.iter().any(|e| e.anchor == candidate) {
            return candidate;
        }
        i += 1;
    }
}

/// HTML-escape special characters for text content.
fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// HTML-escape for use inside attribute values.
fn escape_html_attr(s: &str) -> String {
    s.replace('&', "&amp;").replace('"', "&quot;")
}

// ---------------------------------------------------------------------------
// The outline of printpdf
// ---------------------------------------------------------------------------

/// The title of an HTML document, or nothing.
fn html_title(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let title = lower.find("<title").and_then(|start| {
        let start = start + lower[start..].find('>')? + 1;
        let end = start + lower[start..].find("</title")?;
        Some(strip_html_tags(&html[start..end]).trim().to_owned())
    });
    title.unwrap_or_default()
}

/// Put a mark into each heading that [`extract_headings`] finds, for
/// [`marks::take`] to say where it is.  `first` is the number of the first one.
fn mark_headings(html: &str, first: usize) -> String {
    let mut marked = String::with_capacity(html.len());
    let mut done = 0;
    for (index, start) in scan_headings(html, 6).1.into_iter().enumerate() {
        let colour = first + index + 1;
        let style = format!(
            "position:absolute;width:1px;height:1px;background-color:rgba({},{},{},{MARK_OPACITY})",
            colour >> 16,
            colour >> 8 & 255,
            colour & 255,
        );
        marked += &html[done..start];
        marked += &format!("<div style=\"{style}\"></div>");
        done = start;
    }
    marked + &html[done..]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdf_converter_new_has_no_objects() {
        let conv = PdfConverter::new(PdfGlobal::default());
        assert!(conv.objects.is_empty());
    }

    #[test]
    fn pdf_converter_add_object_increases_count() {
        let mut conv = PdfConverter::new(PdfGlobal::default());
        conv.add_object(PdfObject::default());
        assert_eq!(conv.objects.len(), 1);
    }

    #[test]
    fn pdf_converter_global_returns_settings() {
        let g = PdfGlobal {
            document_title: Some("Test".into()),
            ..Default::default()
        };
        let conv = PdfConverter::new(g);
        assert_eq!(conv.global().document_title.as_deref(), Some("Test"));
    }

    #[test]
    fn convert_returns_error_with_no_objects() {
        let conv = PdfConverter::new(PdfGlobal::default());
        let result = conv.convert();
        assert!(result.is_err());
    }

    #[test]
    fn convert_returns_error_with_object_missing_page() {
        let mut conv = PdfConverter::new(PdfGlobal::default());
        conv.add_object(PdfObject::default()); // page is None
        let result = conv.convert();
        assert!(result.is_err());
    }

    #[test]
    fn unit_real_to_mm_millimeter() {
        let ur = UnitReal {
            value: 10.0,
            unit: Unit::Millimeter,
        };
        assert!((unit_real_to_mm(&ur) - 10.0).abs() < 0.001);
    }

    #[test]
    fn unit_real_to_mm_centimeter() {
        let ur = UnitReal {
            value: 1.0,
            unit: Unit::Centimeter,
        };
        assert!((unit_real_to_mm(&ur) - 10.0).abs() < 0.001);
    }

    #[test]
    fn unit_real_to_mm_inch() {
        let ur = UnitReal {
            value: 1.0,
            unit: Unit::Inch,
        };
        assert!((unit_real_to_mm(&ur) - 25.4).abs() < 0.001);
    }

    #[test]
    fn page_dimensions_portrait_a4() {
        let g = PdfGlobal::default(); // A4, Portrait
        let (w, h) = page_dimensions_mm(&g);
        assert!((w - 210.0).abs() < 0.1);
        assert!((h - 297.0).abs() < 0.1);
    }

    #[test]
    fn page_dimensions_landscape_a4() {
        let g = PdfGlobal {
            orientation: Orientation::Landscape,
            ..Default::default()
        };
        let (w, h) = page_dimensions_mm(&g);
        // Landscape swaps width and height.
        assert!((w - 297.0).abs() < 0.1);
        assert!((h - 210.0).abs() < 0.1);
    }

    #[test]
    fn page_dimensions_letter() {
        let mut g = PdfGlobal::default();
        g.size.page_size = PageSize::Letter;
        let (w, h) = page_dimensions_mm(&g);
        assert!((w - 215.9).abs() < 0.1);
        assert!((h - 279.4).abs() < 0.1);
    }

    #[test]
    fn page_dimensions_custom_explicit() {
        let mut g = PdfGlobal::default();
        g.size.page_size = PageSize::Custom;
        g.size.width = Some(UnitReal {
            value: 100.0,
            unit: Unit::Millimeter,
        });
        g.size.height = Some(UnitReal {
            value: 200.0,
            unit: Unit::Millimeter,
        });
        let (w, h) = page_dimensions_mm(&g);
        assert!((w - 100.0).abs() < 0.1);
        assert!((h - 200.0).abs() < 0.1);
    }

    #[test]
    fn pdf_a_conformance_none_maps_to_custom() {
        let c = pdf_a_conformance_to_printpdf(PdfAConformance::None);
        assert!(matches!(c, PdfConformance::Custom(_)));
    }

    #[test]
    fn pdf_a_conformance_a1b_maps_correctly() {
        let c = pdf_a_conformance_to_printpdf(PdfAConformance::A1b);
        assert!(matches!(c, PdfConformance::A1B_2005_PDF_1_4));
    }

    #[test]
    fn pdf_a_conformance_a2b_maps_correctly() {
        let c = pdf_a_conformance_to_printpdf(PdfAConformance::A2b);
        assert!(matches!(c, PdfConformance::A2B_2011_PDF_1_7));
    }

    #[test]
    fn pdf_a_conformance_a3b_maps_correctly() {
        let c = pdf_a_conformance_to_printpdf(PdfAConformance::A3b);
        assert!(matches!(c, PdfConformance::A3_2012_PDF_1_7));
    }

    // -----------------------------------------------------------------------
    // Header / footer helper tests
    // -----------------------------------------------------------------------

    #[test]
    fn substitute_vars_replaces_date_title_url() {
        let result = substitute_vars(
            "Date: [date] Title: [title] URL: [url]",
            "2024-01-15",
            "My Doc",
            "http://example.com",
        );
        assert_eq!(
            result,
            "Date: 2024-01-15 Title: My Doc URL: http://example.com"
        );
    }

    #[test]
    fn substitute_vars_replaces_page_with_css_span() {
        let result = substitute_vars("Page [page] of [toPage]", "", "", "");
        assert!(result.contains("_wk_page"), "should contain _wk_page span");
        assert!(
            result.contains("_wk_topage"),
            "should contain _wk_topage span"
        );
    }

    #[test]
    fn substitute_vars_leaves_unrecognised_vars_intact() {
        let result = substitute_vars("[unknown]", "d", "t", "u");
        assert_eq!(result, "[unknown]");
    }

    #[test]
    fn build_band_html_empty_when_no_content() {
        let hf = HeaderFooter::default(); // no text, no html_url, line=false
        let result = build_band_html(
            &hf,
            true,
            "d",
            "t",
            "u",
            &wkhtmltopdf_settings::LoadPage::default(),
        )
        .unwrap();
        assert!(result.is_empty());
    }

    #[test]
    fn build_band_html_returns_html_when_left_set() {
        let hf = HeaderFooter {
            left: Some("Left text".into()),
            ..Default::default()
        };
        let result = build_band_html(
            &hf,
            true,
            "d",
            "t",
            "u",
            &wkhtmltopdf_settings::LoadPage::default(),
        )
        .unwrap();
        assert!(result.contains("Left text"));
        assert!(result.contains("position:fixed"));
        assert!(result.contains("top:0"));
    }

    #[test]
    fn build_band_html_footer_positions_at_bottom() {
        let hf = HeaderFooter {
            right: Some("Footer".into()),
            ..Default::default()
        };
        let result = build_band_html(
            &hf,
            false,
            "d",
            "t",
            "u",
            &wkhtmltopdf_settings::LoadPage::default(),
        )
        .unwrap();
        assert!(result.contains("bottom:0"));
    }

    #[test]
    fn build_band_html_line_adds_border() {
        let hf = HeaderFooter {
            center: Some("Title".into()),
            line: true,
            ..Default::default()
        };
        let header = build_band_html(
            &hf,
            true,
            "d",
            "t",
            "u",
            &wkhtmltopdf_settings::LoadPage::default(),
        )
        .unwrap();
        assert!(header.contains("border-bottom"));
        let footer = build_band_html(
            &hf,
            false,
            "d",
            "t",
            "u",
            &wkhtmltopdf_settings::LoadPage::default(),
        )
        .unwrap();
        assert!(footer.contains("border-top"));
    }

    #[test]
    fn build_band_html_applies_font_settings() {
        let hf = HeaderFooter {
            left: Some("x".into()),
            font_name: "Times New Roman".into(),
            font_size: 10,
            ..Default::default()
        };
        let result = build_band_html(
            &hf,
            true,
            "d",
            "t",
            "u",
            &wkhtmltopdf_settings::LoadPage::default(),
        )
        .unwrap();
        assert!(result.contains("Times New Roman"));
        assert!(result.contains("10pt"));
    }

    #[test]
    fn build_band_html_only_line_produces_output() {
        let hf = HeaderFooter {
            line: true,
            ..Default::default()
        };
        let result = build_band_html(
            &hf,
            true,
            "d",
            "t",
            "u",
            &wkhtmltopdf_settings::LoadPage::default(),
        )
        .unwrap();
        assert!(!result.is_empty());
    }

    #[test]
    fn inject_header_footer_noop_when_both_empty() {
        let html = "<html><body>content</body></html>";
        let result = inject_header_footer(html, "", "", 0.0, 0.0);
        assert_eq!(result, html);
    }

    #[test]
    fn inject_header_footer_inserts_after_body_tag() {
        let html = "<html><body>content</body></html>";
        let result = inject_header_footer(html, "<div id='hdr'>H</div>", "", 0.0, 0.0);
        // Header should appear inside <body>
        let body_pos = result.find("<body>").unwrap();
        let hdr_pos = result.find("id='hdr'").unwrap();
        assert!(hdr_pos > body_pos, "header should be after <body>");
    }

    #[test]
    fn inject_header_footer_includes_counter_css() {
        let html = "<html><body>content</body></html>";
        let result = inject_header_footer(html, "<div>H</div>", "", 0.0, 0.0);
        assert!(result.contains("_wk_page"));
        assert!(result.contains("_wk_topage"));
    }

    #[test]
    fn inject_header_footer_adjusts_body_margin() {
        let html = "<html><body>content</body></html>";
        let result = inject_header_footer(html, "<div>H</div>", "<div>F</div>", 2.0, 3.0);
        assert!(result.contains("margin-top:"), "should set top margin");
        assert!(
            result.contains("margin-bottom:"),
            "should set bottom margin"
        );
    }

    #[test]
    fn inject_header_footer_fallback_without_body_tag() {
        let html = "<p>plain content</p>";
        let result = inject_header_footer(html, "<div>H</div>", "", 0.0, 0.0);
        assert!(result.contains("<p>plain content</p>"));
        assert!(result.contains("<div>H</div>"));
    }

    #[test]
    fn current_date_string_format() {
        let date = current_date_string();
        // Format: YYYY-MM-DD  (10 characters, digits and hyphens)
        assert_eq!(date.len(), 10);
        let parts: Vec<&str> = date.split('-').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0].len(), 4); // year
        assert_eq!(parts[1].len(), 2); // month
        assert_eq!(parts[2].len(), 2); // day
    }

    // -----------------------------------------------------------------------
    // TOC generation tests
    // -----------------------------------------------------------------------

    #[test]
    fn extract_headings_basic() {
        let html = "<h1>Chapter One</h1><h2>Section 1.1</h2><h1>Chapter Two</h1>";
        let entries = extract_headings(html, 3);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].level, 1);
        assert_eq!(entries[0].text, "Chapter One");
        assert_eq!(entries[1].level, 2);
        assert_eq!(entries[1].text, "Section 1.1");
        assert_eq!(entries[2].level, 1);
        assert_eq!(entries[2].text, "Chapter Two");
    }

    #[test]
    fn extract_headings_uses_existing_id() {
        let html = "<h1 id=\"intro\">Introduction</h1>";
        let entries = extract_headings(html, 3);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].anchor, "intro");
    }

    #[test]
    fn extract_headings_generates_anchor_when_no_id() {
        let html = "<h2>Hello World</h2>";
        let entries = extract_headings(html, 3);
        assert_eq!(entries.len(), 1);
        assert!(!entries[0].anchor.is_empty());
        assert_eq!(entries[0].anchor, "hello-world");
    }

    #[test]
    fn extract_headings_depth_limit() {
        let html = "<h1>One</h1><h2>Two</h2><h3>Three</h3><h4>Four</h4>";
        let entries = extract_headings(html, 2);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].level, 1);
        assert_eq!(entries[1].level, 2);
    }

    #[test]
    fn extract_headings_unique_anchors_for_same_text() {
        let html = "<h1>Section</h1><h2>Section</h2><h3>Section</h3>";
        let entries = extract_headings(html, 6);
        assert_eq!(entries.len(), 3);
        let anchors: Vec<&str> = entries.iter().map(|e| e.anchor.as_str()).collect();
        assert_eq!(anchors[0], "section");
        assert_eq!(anchors[1], "section-2");
        assert_eq!(anchors[2], "section-3");
    }

    #[test]
    fn extract_headings_strips_inner_html() {
        let html = "<h1><strong>Bold <em>Title</em></strong></h1>";
        let entries = extract_headings(html, 3);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].text, "Bold Title");
    }

    #[test]
    fn extract_headings_empty_html() {
        let entries = extract_headings("", 3);
        assert!(entries.is_empty());
    }

    #[test]
    fn extract_headings_no_headings() {
        let html = "<p>Just a paragraph</p><div>Some content</div>";
        let entries = extract_headings(html, 3);
        assert!(entries.is_empty());
    }

    #[test]
    fn inject_heading_anchors_adds_id_where_missing() {
        let html = "<h1>Title</h1>";
        let headings = extract_headings(html, 3);
        let injected = inject_heading_anchors(html, &headings, 3);
        assert!(
            injected.contains("id=\"title\""),
            "should contain id='title', got: {injected}"
        );
    }

    #[test]
    fn inject_heading_anchors_preserves_existing_id() {
        let html = "<h1 id=\"my-section\">Title</h1>";
        let headings = extract_headings(html, 3);
        let injected = inject_heading_anchors(html, &headings, 3);
        assert!(injected.contains("id=\"my-section\""));
        // Should not have a duplicate id attribute
        let count = injected.matches("id=").count();
        assert_eq!(count, 1);
    }

    #[test]
    fn inject_heading_anchors_empty_headings_is_noop() {
        let html = "<h1>Title</h1>";
        let result = inject_heading_anchors(html, &[], 3);
        assert_eq!(result, html);
    }

    #[test]
    fn generate_toc_html_contains_title() {
        let toc = wkhtmltopdf_settings::TableOfContent {
            caption_text: "My TOC".into(),
            ..Default::default()
        };
        let html = generate_toc_html(&[], &toc);
        assert!(html.contains("My TOC"));
    }

    #[test]
    fn generate_toc_html_contains_headings() {
        let headings = vec![
            HeadingEntry {
                level: 1,
                text: "Chapter 1".into(),
                anchor: "chapter-1".into(),
            },
            HeadingEntry {
                level: 2,
                text: "Section 1.1".into(),
                anchor: "section-1-1".into(),
            },
        ];
        let toc = wkhtmltopdf_settings::TableOfContent::default();
        let html = generate_toc_html(&headings, &toc);
        assert!(html.contains("Chapter 1"));
        assert!(html.contains("Section 1.1"));
    }

    #[test]
    fn generate_toc_html_dotted_lines_enabled() {
        let headings = vec![HeadingEntry {
            level: 1,
            text: "Title".into(),
            anchor: "title".into(),
        }];
        let toc = wkhtmltopdf_settings::TableOfContent {
            use_dotted_lines: true,
            ..Default::default()
        };
        let html = generate_toc_html(&headings, &toc);
        assert!(html.contains("_wk_toc_dots"), "dotted-line element missing");
        // The dotted-line span should NOT be hidden
        assert!(!html.contains("visibility:hidden"));
    }

    #[test]
    fn generate_toc_html_dotted_lines_disabled() {
        let headings = vec![HeadingEntry {
            level: 1,
            text: "Title".into(),
            anchor: "title".into(),
        }];
        let toc = wkhtmltopdf_settings::TableOfContent {
            use_dotted_lines: false,
            ..Default::default()
        };
        let html = generate_toc_html(&headings, &toc);
        assert!(html.contains("visibility:hidden"), "dots should be hidden");
    }

    #[test]
    fn generate_toc_html_forward_links_enabled() {
        let headings = vec![HeadingEntry {
            level: 1,
            text: "Intro".into(),
            anchor: "intro".into(),
        }];
        let toc = wkhtmltopdf_settings::TableOfContent {
            forward_links: true,
            ..Default::default()
        };
        let html = generate_toc_html(&headings, &toc);
        assert!(html.contains("href=\"#intro\""));
    }

    #[test]
    fn generate_toc_html_forward_links_disabled() {
        let headings = vec![HeadingEntry {
            level: 1,
            text: "Intro".into(),
            anchor: "intro".into(),
        }];
        let toc = wkhtmltopdf_settings::TableOfContent {
            forward_links: false,
            ..Default::default()
        };
        let html = generate_toc_html(&headings, &toc);
        assert!(!html.contains("href=\"#intro\""));
        assert!(html.contains("Intro"));
    }

    #[test]
    fn generate_toc_html_indentation_increases_per_level() {
        let headings = vec![
            HeadingEntry {
                level: 1,
                text: "H1".into(),
                anchor: "h1".into(),
            },
            HeadingEntry {
                level: 2,
                text: "H2".into(),
                anchor: "h2".into(),
            },
            HeadingEntry {
                level: 3,
                text: "H3".into(),
                anchor: "h3".into(),
            },
        ];
        let toc = wkhtmltopdf_settings::TableOfContent {
            indentation: "1em".into(),
            ..Default::default()
        };
        let html = generate_toc_html(&headings, &toc);
        // h1 has 0 indentation, h2 has 1em, h3 has 2em
        assert!(
            html.contains("margin-left:0.00em"),
            "h1 should have 0em indent"
        );
        assert!(
            html.contains("margin-left:1.00em"),
            "h2 should have 1em indent"
        );
        assert!(
            html.contains("margin-left:2.00em"),
            "h3 should have 2em indent"
        );
    }

    #[test]
    fn generate_toc_html_toc_anchor_in_title() {
        let toc = wkhtmltopdf_settings::TableOfContent::default();
        let html = generate_toc_html(&[], &toc);
        assert!(
            html.contains("id=\"_wk_toc\""),
            "TOC title needs back-link anchor"
        );
    }

    #[test]
    fn a_toc_has_all_headings_by_default() {
        let toc = wkhtmltopdf_settings::TableOfContent::default();
        assert_eq!(toc.depth, 9);
    }

    #[test]
    fn slugify_text_basic() {
        assert_eq!(slugify_text("Hello World"), "hello-world");
        assert_eq!(slugify_text("  spaces  "), "spaces");
        assert_eq!(slugify_text("Special & Chars!"), "special-chars");
        assert_eq!(slugify_text(""), "heading");
    }

    #[test]
    fn make_unique_anchor_no_conflict() {
        let existing: Vec<HeadingEntry> = vec![];
        assert_eq!(make_unique_anchor("section", &existing), "section");
    }

    #[test]
    fn make_unique_anchor_with_conflict() {
        let existing = vec![HeadingEntry {
            level: 1,
            text: "S".into(),
            anchor: "section".into(),
        }];
        assert_eq!(make_unique_anchor("section", &existing), "section-2");
    }

    #[test]
    fn escape_html_escapes_special_chars() {
        assert_eq!(
            escape_html("<b>Hello & \"World\"</b>"),
            "&lt;b&gt;Hello &amp; &quot;World&quot;&lt;/b&gt;"
        );
    }

    #[test]
    fn validate_local_path_accepts_normal_paths() {
        assert!(validate_local_path("/tmp/output.pdf").is_ok());
        assert!(validate_local_path("relative/dir/file.html").is_ok());
        assert!(validate_local_path("file.html").is_ok());
    }

    #[test]
    fn validate_local_path_rejects_parent_dir() {
        assert!(validate_local_path("../sensitive/file.txt").is_err());
        assert!(validate_local_path("/tmp/../outside/file.txt").is_err());
        assert!(validate_local_path("safe/../../escape.html").is_err());
    }
}
