//! Gives the PDFs of the system's WebKit on macOS the transparency that their
//! writer, Quartz, leaves out or writes so that few viewers show it.
//!
//! Three things are wrong in them:
//!
//! - What has a CSS mask is a group with the mask as the last thing in it.  On the
//!   screen the mask is combined with the rest by "destination in", which PDF does
//!   not know, so it is painted over the rest instead.  `gradient_alphas.js` has
//!   marked it, and here the rest becomes a group of its own that has the mask as its
//!   soft mask.
//! - Gradients have no opacity.  `gradient_alphas.js` has put one below each of
//!   them that says what it is, and that becomes its soft mask.
//! - Soft masks, which text with a gradient and references to `<clipPath>` and
//!   `<mask>` have, are placed by the coordinates in use and by a `Matrix`.  Quartz
//!   itself, and so Preview, looks for them where they would be on the page without
//!   these, finds nothing there and paints everything.  Cairo fails at the `Matrix`.
//!   Here each is made for the coordinates of the page, and is only set while these
//!   are in use.  That is the same for a viewer that gets it right.
//!
//! Quartz does not find those either that are in another soft mask, or in a form that
//! is no group, so there are none of these.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use lopdf::content::{Content, Operation};
use lopdf::{dictionary, Dictionary, Document, Error, Object, ObjectId, Stream};
use wkhtmltopdf_core::renderer::{MASK_GRADIENT, OPACITY_GRADIENT};

use crate::marks::{around, common, floats};
use crate::scale::inherited;

/// Left, bottom, right and top.
type Sides = [f64; 4];

/// Deeper than forms are in each other in any real document, so that one that
/// contains itself ends.
const MAX_DEPTH: usize = 50;

/// Whether anything in a PDF may have to be rewritten.
pub(crate) fn may_be_wrong(pdf: &[u8]) -> bool {
    [b"/SMask".as_slice(), b"/Shading", b"/Pattern", b"/Group"]
        .iter()
        .any(|name| pdf.windows(name.len()).any(|part| part == *name))
}

/// Rewrite all pages of a document.  The coordinates of the pages have to be final.
/// Gives the numbers of the pages that could not be read, which stay as they are.
pub(crate) fn rewrite(doc: &mut Document) -> Vec<usize> {
    let pages: Vec<ObjectId> = doc.page_iter().collect();
    let mut rewriter = Rewriter {
        doc,
        affected: HashMap::new(),
        ours: HashMap::new(),
        functions: HashMap::new(),
        forms: BTreeMap::new(),
        below: None,
    };
    let pages = (1..).zip(pages);
    let failed = pages.filter(|(_, page)| rewriter.page(*page).is_err());
    failed.map(|(number, _)| number).collect()
}

/// A matrix of a PDF, which has six numbers.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Matrix([f64; 6]);

impl Matrix {
    const IDENTITY: Self = Self([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    /// What the operands of `cm` or a `Matrix` say.
    fn read(numbers: &[Object]) -> Option<Self> {
        floats(numbers).try_into().ok().map(Self)
    }

    /// The one that does this first and then the other.
    fn then(self, other: Self) -> Self {
        let ([a, b, c, d, e, f], n) = (self.0, other.0);
        Self([
            a * n[0] + b * n[2],
            a * n[1] + b * n[3],
            c * n[0] + d * n[2],
            c * n[1] + d * n[3],
            e * n[0] + f * n[2] + n[4],
            e * n[1] + f * n[3] + n[5],
        ])
    }

    fn inverse(self) -> Option<Self> {
        let [a, b, c, d, e, f] = self.0;
        let size = a * d - b * c;
        (size.abs() > 1e-9).then_some({
            Self([
                d / size,
                -b / size,
                -c / size,
                a / size,
                (c * f - d * e) / size,
                (b * e - a * f) / size,
            ])
        })
    }

    fn point(self, x: f64, y: f64) -> (f64, f64) {
        let [a, b, c, d, e, f] = self.0;
        (a * x + c * y + e, b * x + d * y + f)
    }

    /// The sides of what these become.
    fn sides(self, [left, bottom, right, top]: Sides) -> Sides {
        around(&[
            self.point(left, bottom),
            self.point(right, bottom),
            self.point(left, top),
            self.point(right, top),
        ])
    }

    /// Whether both put everything on a page at the same place.
    fn is_like(self, other: Self) -> bool {
        let pairs = self.0.iter().zip(other.0);
        pairs
            .zip([1e-4, 1e-4, 1e-4, 1e-4, 0.01, 0.01])
            .all(|((a, b), error)| (a - b).abs() < error)
    }

    fn operation(self) -> Operation {
        Operation::new("cm", reals(&self.0))
    }

    /// The same for all that are alike, to find them.
    fn key(self) -> [i64; 6] {
        self.0.map(|number| (number * 1e4).round() as i64)
    }
}

fn reals(numbers: &[f64]) -> Vec<Object> {
    let numbers = numbers.iter();
    numbers.map(|number| Object::Real(*number as f32)).collect()
}

fn draw(name: Object) -> Operation {
    Operation::new("Do", vec![name])
}

/// The resource that an operation uses, or nothing.
fn name_of(operation: &Operation) -> Vec<u8> {
    match &operation.operands[..] {
        [.., Object::Name(name)] => name.clone(),
        _ => Vec::new(),
    }
}

/// What makes a form a picture of its own, in this colour space.
fn group(space: &str) -> Dictionary {
    dictionary! { "S" => "Transparency", "CS" => space, "I" => true }
}

/// The `Matrix` of a form.
fn own_matrix(form: &Dictionary) -> Matrix {
    let own = form.get(b"Matrix").and_then(Object::as_array).ok();
    own.and_then(|own| Matrix::read(own))
        .unwrap_or(Matrix::IDENTITY)
}

/// What is saved by `q`, as far as it matters here.
#[derive(Clone, Copy)]
struct State {
    matrix: Matrix,
    /// What is outside of these sides of the page is not shown.
    clip: Sides,
    /// Shapes are filled with a picture of an opacity.
    fills_with_opacity: bool,
    has_soft_mask: bool,
    /// What is drawn covers what is below it.
    is_plain: bool,
}

/// Follows a content stream.
struct Tracker {
    state: State,
    saved: Vec<State>,
    path: Vec<(f64, f64)>,
    is_clip: bool,
}

impl Tracker {
    fn new(matrix: Matrix, clip: Sides) -> Self {
        let state = State {
            matrix,
            clip,
            fills_with_opacity: false,
            has_soft_mask: false,
            is_plain: true,
        };
        Self {
            state,
            saved: Vec::new(),
            path: Vec::new(),
            is_clip: false,
        }
    }

    fn follow(&mut self, operation: &Operation) {
        let state = &mut self.state;
        let operands = &operation.operands;
        match operation.operator.as_str() {
            "q" => self.saved.push(*state),
            "Q" => *state = self.saved.pop().unwrap_or(*state),
            "cm" => {
                if let Some(matrix) = Matrix::read(operands) {
                    state.matrix = matrix.then(state.matrix);
                }
            }
            "re" => {
                if let [x, y, width, height] = floats(operands)[..] {
                    for (x, y) in [
                        (x, y),
                        (x + width, y),
                        (x, y + height),
                        (x + width, y + height),
                    ] {
                        self.path.push(state.matrix.point(x, y));
                    }
                }
            }
            // A curve is within the points that describe it.
            "m" | "l" | "c" | "v" | "y" => {
                for point in floats(operands).chunks_exact(2) {
                    self.path.push(state.matrix.point(point[0], point[1]));
                }
            }
            "W" | "W*" => self.is_clip = true,
            "n" | "f" | "F" | "f*" | "S" | "s" | "B" | "B*" | "b" | "b*" => {
                if std::mem::take(&mut self.is_clip) {
                    let nothing = [state.clip[0], state.clip[1], state.clip[0], state.clip[1]];
                    state.clip = common(state.clip, around(&self.path)).unwrap_or(nothing);
                }
                self.path.clear();
            }
            "cs" | "sc" | "scn" | "g" | "rg" | "k" => state.fills_with_opacity = false,
            _ => {}
        }
    }
}

/// What a gradient of `gradient_alphas.js` is for.
#[derive(Clone, Copy)]
enum Ours {
    /// It has the opacity of the one above it.  This is the same one in grey.
    Opacity(ObjectId),
    /// It says that what it is in is a CSS mask.
    Mask,
}

/// What a content stream draws, and the resources it uses.
struct Drawing {
    operations: Vec<Operation>,
    resources: Dictionary,
}

struct Rewriter<'a> {
    doc: &'a mut Document,
    /// Whether anything in a form may have to be rewritten.
    affected: HashMap<ObjectId, bool>,
    /// What each shading that was looked at is for, if it is one of ours.
    ours: HashMap<ObjectId, Option<Ours>>,
    /// The functions that give these opacities, one for all gradients that are alike.
    functions: HashMap<Vec<u8>, ObjectId>,
    /// The forms that were rewritten, for where they are on a page.
    forms: BTreeMap<(ObjectId, [i64; 6]), ObjectId>,
    /// The opacity that was painted last, and where.
    below: Option<(Matrix, ObjectId)>,
}

impl Rewriter<'_> {
    fn page(&mut self, page: ObjectId) -> Result<(), Error> {
        let Some(Object::Dictionary(resources)) = inherited(self.doc, page, b"Resources") else {
            return Ok(());
        };
        if !self.is_affected(&resources, 0) {
            return Ok(());
        }
        let media_box = inherited(self.doc, page, b"MediaBox");
        let media_box = media_box.as_ref().and_then(|sides| sides.as_array().ok());
        let Some(Ok(sides)) = media_box.map(|sides| floats(sides).try_into()) else {
            return Ok(());
        };
        let drawing = Drawing {
            operations: Content::decode(&self.doc.get_page_content(page))?.operations,
            resources,
        };
        self.below = None;
        let drawing = self.drawing(drawing, Matrix::IDENTITY, sides, 0)?;
        let content = self.add_stream(Dictionary::new(), &drawing.operations)?;
        let page = self.doc.get_dictionary_mut(page)?;
        page.set("Contents", content);
        page.set("Resources", drawing.resources);
        Ok(())
    }

    // ── What is in a document ────────────────────────────────────────────────

    /// A resource, by its kind and name.
    fn find<'b>(
        &'b self,
        resources: &'b Dictionary,
        kind: &[u8],
        name: &[u8],
    ) -> Option<&'b Object> {
        self.doc
            .get_dict_in_dict(resources, kind)
            .ok()?
            .get(name)
            .ok()
    }

    fn find_form(&self, resources: &Dictionary, name: &[u8]) -> Option<ObjectId> {
        let id = self
            .find(resources, b"XObject", name)?
            .as_reference()
            .ok()?;
        let form = self.doc.get_object(id).ok()?.as_stream().ok()?;
        let kind = form.dict.get(b"Subtype").and_then(Object::as_name);
        (kind.ok()? == b"Form").then_some(id)
    }

    /// The names and values of all resources of a kind.
    fn all(&self, resources: &Dictionary, kind: &[u8]) -> Vec<(Vec<u8>, Object)> {
        let found = self.doc.get_dict_in_dict(resources, kind);
        let found = found.into_iter().flat_map(Dictionary::iter);
        found
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect()
    }

    /// Whether anything that is drawn with these resources may have to be rewritten.
    /// That is found out before any drawing is read, because most are fine.
    fn is_affected(&mut self, resources: &Dictionary, depth: usize) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        for (name, _) in self.all(resources, b"ExtGState") {
            if self.soft_mask(resources, &name).is_some() {
                return true;
            }
        }
        for (_, shading) in self.all(resources, b"Shading") {
            if self.ours(&shading).is_some() {
                return true;
            }
        }
        for (_, pattern) in self.all(resources, b"Pattern") {
            if self.shows_opacity(&pattern, 0) {
                return true;
            }
        }
        for (name, object) in self.all(resources, b"XObject") {
            let Some(id) = self.find_form(resources, &name) else {
                if self.shows_opacity(&object, 0) {
                    return true;
                }
                continue;
            };
            if self.is_form_affected(id, resources, depth) {
                return true;
            }
        }
        false
    }

    fn is_form_affected(&mut self, form: ObjectId, outer: &Dictionary, depth: usize) -> bool {
        if let Some(known) = self.affected.get(&form) {
            return *known;
        }
        // Until it is known, for one that contains itself.
        self.affected.insert(form, false);
        let resources = self.form_resources(form, outer);
        let is_affected = self.is_affected(&resources, depth + 1);
        self.affected.insert(form, is_affected);
        is_affected
    }

    /// The resources of a form.  One without any uses those of where it is drawn.
    fn form_resources(&self, form: ObjectId, outer: &Dictionary) -> Dictionary {
        let form = self.doc.get_object(form).and_then(Object::as_stream);
        let own = form.and_then(|form| self.doc.get_dict_in_dict(&form.dict, b"Resources"));
        own.unwrap_or(outer).clone()
    }

    /// Settings with a soft mask, and the form that is the mask.
    fn soft_mask(&self, resources: &Dictionary, name: &[u8]) -> Option<(Dictionary, ObjectId)> {
        let settings = self.find(resources, b"ExtGState", name)?;
        let settings = self.doc.dereference(settings).ok()?.1.as_dict().ok()?;
        // It is the name `None` in settings that take a mask away.
        let mask = self.doc.get_dict_in_dict(settings, b"SMask").ok()?;
        let form = mask.get(b"G").and_then(Object::as_reference).ok()?;
        Some((settings.clone(), form))
    }

    fn ours(&mut self, shading: &Object) -> Option<Ours> {
        let id = shading.as_reference().ok()?;
        if let Some(known) = self.ours.get(&id) {
            return *known;
        }
        let ours = self.read_shading(id);
        self.ours.insert(id, ours);
        ours
    }

    fn read_shading(&mut self, shading: ObjectId) -> Option<Ours> {
        let mut shading = self.doc.get_dictionary(shading).ok()?.clone();
        let function = self.doc.dereference(shading.get(b"Function").ok()?).ok()?.1;
        let function = function.as_stream().ok()?;
        let number = |key: &[u8]| function.dict.get(key).and_then(Object::as_i64).ok();
        if number(b"FunctionType") != Some(0) || number(b"BitsPerSample") != Some(8) {
            return None;
        }
        let colours = function.get_plain_content().ok()?;
        if reds(&colours, MASK_GRADIENT).is_some() {
            return Some(Ours::Mask);
        }
        let opacities = reds(&colours, OPACITY_GRADIENT)?;
        let mut dict = function.dict.clone();
        for key in [b"Length".as_slice(), b"Filter", b"DecodeParms"] {
            dict.remove(key);
        }
        for key in ["Range", "Decode"] {
            dict.set(key, vec![0.into(), 1.into()]);
        }
        let function = match self.functions.get(&opacities) {
            Some(known) => *known,
            None => {
                let mut function = Stream::new(dict, opacities.clone());
                function.compress().ok()?;
                let id = self.doc.add_object(function);
                self.functions.insert(opacities, id);
                id
            }
        };
        shading.set("Function", function);
        shading.set("ColorSpace", "DeviceGray");
        Some(Ours::Opacity(self.doc.add_object(shading)))
    }

    /// Whether a pattern or picture shows nothing but an opacity of ours.  It is one
    /// picture, which may be in forms.
    fn shows_opacity(&self, object: &Object, depth: usize) -> bool {
        let Ok((_, Object::Stream(stream))) = self.doc.dereference(object) else {
            return false;
        };
        let kind = stream.dict.get(b"Subtype").and_then(Object::as_name).ok();
        if kind == Some(b"Image") {
            let bits = stream
                .dict
                .get(b"BitsPerComponent")
                .and_then(Object::as_i64);
            let is_plain = bits.is_ok_and(|bits| bits == 8);
            return is_plain
                && stream
                    .get_plain_content()
                    .is_ok_and(|content| reds(&content, OPACITY_GRADIENT).is_some());
        }
        let Ok(resources) = self.doc.get_dict_in_dict(&stream.dict, b"Resources") else {
            return false;
        };
        match &self.all(resources, b"XObject")[..] {
            [(_, only)] => depth < MAX_DEPTH && self.shows_opacity(only, depth + 1),
            _ => false,
        }
    }

    /// Where a group draws the CSS mask of what it drew before, if it does: that is
    /// another group, and the last thing in it.
    fn mask_at(&mut self, group: &Drawing) -> Option<usize> {
        let mut operations = group.operations.iter();
        let at = operations.rposition(|operation| operation.operator == "Do")?;
        let mask = self.find_form(&group.resources, &name_of(&group.operations[at]))?;
        let resources = self.form_resources(mask, &group.resources);
        let shadings = self.all(&resources, b"Shading").into_iter();
        let mut ours = shadings.filter_map(|(_, shading)| self.ours(&shading));
        ours.any(|ours| matches!(ours, Ours::Mask)).then_some(at)
    }

    fn setting<'b>(
        &'b self,
        resources: &'b Dictionary,
        name: &[u8],
        key: &[u8],
    ) -> Option<&'b Object> {
        let settings = self.find(resources, b"ExtGState", name)?;
        let settings = self.doc.dereference(settings).ok()?.1.as_dict().ok()?;
        Some(self.doc.dereference(settings.get(key).ok()?).ok()?.1)
    }

    /// Whether what is drawn with these settings covers what is below it.
    fn is_plain(&self, resources: &Dictionary, name: &[u8]) -> bool {
        let setting = |key| self.setting(resources, name, key);
        setting(b"ca").map_or(true, |opacity| opacity.as_float().is_ok_and(|o| o >= 1.0))
            && setting(b"BM").map_or(true, |mode| matches!(mode.as_name(), Ok(b"Normal")))
            && setting(b"SMask").map_or(true, |mask| matches!(mask.as_name(), Ok(b"None")))
    }

    fn read_form(&self, form: ObjectId, outer: &Dictionary) -> Result<Drawing, Error> {
        let stream = self.doc.get_object(form)?.as_stream()?;
        Ok(Drawing {
            operations: Content::decode(&stream.get_plain_content()?)?.operations,
            resources: self.form_resources(form, outer),
        })
    }

    // ── Rewriting ────────────────────────────────────────────────────────────

    /// Rewrite what is drawn with these coordinates, within these sides of a page.
    fn drawing(
        &mut self,
        drawing: Drawing,
        matrix: Matrix,
        clip: Sides,
        depth: usize,
    ) -> Result<Drawing, Error> {
        let Drawing {
            operations,
            mut resources,
        } = drawing;
        let mut tracker = Tracker::new(matrix, clip);
        let mut result = Vec::with_capacity(operations.len());
        for mut operation in operations {
            tracker.follow(&operation);
            let state = tracker.state;
            let name = name_of(&operation);
            match operation.operator.as_str() {
                "gs" => {
                    if self.setting(&resources, &name, b"SMask").is_some() {
                        let mask = self.soft_mask(&resources, &name);
                        tracker.state.has_soft_mask = mask.is_some();
                        if let Some((settings, form)) = mask {
                            let form = self.form(form, &resources, state.matrix, clip, depth)?;
                            let set =
                                self.set_mask(settings, form, state.matrix, &mut resources)?;
                            if !set.is_empty() {
                                result.extend(set);
                                continue;
                            }
                        }
                    }
                }
                "sh" => {
                    let shading = self.find(&resources, b"Shading", &name).cloned();
                    match shading.and_then(|shading| self.ours(&shading)) {
                        Some(Ours::Opacity(opacity)) => {
                            self.below = Some((state.matrix, opacity));
                            continue;
                        }
                        Some(Ours::Mask) => continue,
                        None => {}
                    }
                    if let Some(opacity) = self.take_below(state.matrix) {
                        let shade = self.shade(operation, opacity, state, &mut resources)?;
                        result.extend(shade);
                        continue;
                    }
                }
                "scn" if !name.is_empty() => {
                    let pattern = self.find(&resources, b"Pattern", &name);
                    let pattern = pattern.cloned().unwrap_or(Object::Null);
                    tracker.state.fills_with_opacity = self.shows_opacity(&pattern, 0);
                }
                "f" | "F" | "f*" if state.fills_with_opacity => operation.operator = "n".into(),
                "Do" => {
                    if let Some(form) = self.find_form(&resources, &name) {
                        let is_affected =
                            self.below.is_some() || self.is_form_affected(form, &resources, depth);
                        if depth < MAX_DEPTH && is_affected {
                            let form =
                                self.form(form, &resources, state.matrix, state.clip, depth + 1)?;
                            let name = self.add_resource(&mut resources, "XObject", form.into())?;
                            operation.operands = vec![name];
                        }
                    } else if let Some(picture) = self.find(&resources, b"XObject", &name) {
                        if self.shows_opacity(picture, 0) {
                            continue;
                        }
                    }
                }
                _ => {}
            }
            result.push(operation);
        }
        Ok(self.with_used(result, resources))
    }

    /// A drawing with those of these resources that it uses, so that the others are
    /// not in the document any more.
    fn with_used(&self, operations: Vec<Operation>, mut resources: Dictionary) -> Drawing {
        for (kind, operators) in [
            ("ExtGState", &["gs"][..]),
            ("Shading", &["sh"]),
            ("Pattern", &["scn", "SCN"]),
            ("XObject", &["Do"]),
        ] {
            let users = operations.iter();
            let users = users.filter(|user| operators.contains(&user.operator.as_str()));
            let used: BTreeSet<Vec<u8>> = users.map(name_of).collect();
            let all = self.all(&resources, kind.as_bytes());
            if !all.is_empty() {
                let all = all.into_iter().filter(|(name, _)| used.contains(name));
                resources.set(kind, all.collect::<Dictionary>());
            }
        }
        Drawing {
            operations,
            resources,
        }
    }

    /// A form as it has to be where it is drawn with these coordinates.
    fn form(
        &mut self,
        form: ObjectId,
        outer: &Dictionary,
        matrix: Matrix,
        clip: Sides,
        depth: usize,
    ) -> Result<ObjectId, Error> {
        let key = (form, matrix.key());
        // A gradient in it can have an opacity that was painted before.
        let is_alone = self.below.is_none();
        if let Some(known) = self.forms.get(&key).filter(|_| is_alone) {
            return Ok(*known);
        }
        let mut dict = self.form_dict(form)?;
        let matrix = own_matrix(&dict).then(matrix);

        let mut drawing = self.read_form(form, outer)?;
        let mask_at = match dict.has(b"Group") {
            true => self.mask_at(&drawing),
            false => None,
        };
        // Without an inverse nobody can see it.
        let drawing = if let (Some(at), Some(_)) = (mask_at, matrix.inverse()) {
            let mask = Drawing {
                operations: only_last(&drawing.operations, at),
                resources: drawing.resources.clone(),
            };
            drawing.operations.remove(at);
            let mut part = dict.clone();
            part.remove(b"Matrix");
            self.below = None;
            let content = self.drawing(drawing, matrix, clip, depth + 1)?;
            let content = self.add_form(part.clone(), content)?;
            self.below = None;
            let grey = self.in_grey(&mask, matrix, clip, depth)?;
            let grey = grey.and_then(|(grey, has_ours)| has_ours.then_some(grey));
            let kind = if grey.is_some() {
                "Luminosity"
            } else {
                "Alpha"
            };
            let mask = match grey {
                Some(grey) => {
                    part.set("Group", group("DeviceGray"));
                    grey
                }
                None => self.drawing(mask, matrix, clip, depth + 1)?,
            };
            let mask = self.add_form(part, mask)?;
            self.below = None;

            let mut resources = Dictionary::new();
            let settings = dictionary! { "SMask" => dictionary! { "S" => kind } };
            let mut operations = self.set_mask(settings, mask, matrix, &mut resources)?;
            operations.push(draw(self.add_resource(
                &mut resources,
                "XObject",
                content.into(),
            )?));
            Drawing {
                operations,
                resources,
            }
        } else {
            self.drawing(drawing, matrix, clip, depth)?
        };
        // Quartz looks for the soft masks at the right place in a group only.  This kind
        // looks the same as a form that is none.
        if !dict.has(b"Group") {
            dict.set("Group", dictionary! { "S" => "Transparency" });
        }
        let id = self.add_form(dict, drawing)?;
        if is_alone {
            self.forms.insert(key, id);
        }
        Ok(id)
    }

    /// What a mask draws in shades of grey that are its opacity, and whether it has
    /// gradients of ours.  `None` if it has something that this does not know.
    ///
    /// Quartz does not find a soft mask that is within another one, so the gradients
    /// in a mask cannot have any.
    fn in_grey(
        &mut self,
        mask: &Drawing,
        matrix: Matrix,
        clip: Sides,
        depth: usize,
    ) -> Result<Option<(Drawing, bool)>, Error> {
        let Some(inverse) = matrix.inverse() else {
            return Ok(None);
        };
        let mut resources = mask.resources.clone();
        // What is opaque hides what is below it, but two that are half opaque are
        // together three quarters opaque.  That is what this blend mode does.
        let screen = dictionary! { "BM" => "Screen" };
        let screen = self.add_resource(&mut resources, "ExtGState", screen.into())?;
        let simple = |operator: &str| Operation::new(operator, vec![]);
        let white = |operator: &str| Operation::new(operator, vec![1.into()]);

        let mut tracker = Tracker::new(matrix, clip);
        let mut has_ours = false;
        let mut result = Vec::new();
        for operation in &mask.operations {
            tracker.follow(operation);
            let state = tracker.state;
            let name = name_of(operation);
            match operation.operator.as_str() {
                "sh" => {
                    let shading = self.find(&resources, b"Shading", &name).cloned();
                    let ours = shading.and_then(|shading| self.ours(&shading));
                    if let Some(Ours::Mask) = ours {
                        continue;
                    }
                    result.push(simple("q"));
                    if let Some(Ours::Opacity(opacity)) = ours {
                        has_ours = true;
                        self.below = Some((state.matrix, opacity));
                        let name = self.add_resource(&mut resources, "Shading", opacity.into())?;
                        result.push(Operation::new("gs", vec![screen.clone()]));
                        result.push(Operation::new("sh", vec![name]));
                    } else if self.take_below(state.matrix).is_none() {
                        // It is opaque.
                        let inverse = state.matrix.inverse().unwrap_or(inverse);
                        let [left, bottom, right, top] = inverse.sides(state.clip);
                        let sides = [left, bottom, right - left, top - bottom];
                        result.push(white("g"));
                        result.push(Operation::new("re", reals(&sides)));
                        result.push(simple("f"));
                    }
                    result.push(simple("Q"));
                }
                "sc" | "scn" | "SC" | "SCN" if !name.is_empty() => return Ok(None),
                "g" | "rg" | "k" | "sc" | "scn" | "cs" => result.push(white("g")),
                "G" | "RG" | "K" | "SC" | "SCN" | "CS" => result.push(white("G")),
                "gs" => {
                    if self.setting(&resources, &name, b"SMask").is_some() {
                        return Ok(None);
                    }
                    tracker.state.is_plain = self.is_plain(&resources, &name);
                    result.push(operation.clone());
                }
                "Do" => {
                    let grey = if let Some(form) = self.find_form(&resources, &name) {
                        // An opacity is for all of a form, and not for what is in it.
                        if !state.is_plain || depth > MAX_DEPTH {
                            return Ok(None);
                        }
                        let mut dict = self.form_dict(form)?;
                        let matrix = own_matrix(&dict).then(state.matrix);
                        let form = self.read_form(form, &resources)?;
                        let Some((grey, has)) =
                            self.in_grey(&form, matrix, state.clip, depth + 1)?
                        else {
                            return Ok(None);
                        };
                        has_ours |= has;
                        dict.remove(b"Group");
                        self.add_form(dict, grey)?
                    } else if let Some(picture) = self.white_picture(&resources, &name)? {
                        picture
                    } else {
                        return Ok(None);
                    };
                    let name = self.add_resource(&mut resources, "XObject", grey.into())?;
                    result.push(draw(name));
                }
                _ => result.push(operation.clone()),
            }
        }
        let grey = self.with_used(result, resources);
        Ok(Some((grey, has_ours)))
    }

    /// What a form says about itself, without how its content is written.
    fn form_dict(&self, form: ObjectId) -> Result<Dictionary, Error> {
        let mut dict = self.doc.get_object(form)?.as_stream()?.dict.clone();
        for key in [b"Length".as_slice(), b"Filter", b"DecodeParms"] {
            dict.remove(key);
        }
        Ok(dict)
    }

    /// A picture that is white with the opacity of another one.
    fn white_picture(
        &mut self,
        resources: &Dictionary,
        name: &[u8],
    ) -> Result<Option<ObjectId>, Error> {
        let picture = self.find(resources, b"XObject", name);
        let picture = picture.and_then(|picture| self.doc.dereference(picture).ok());
        let Some((_, Object::Stream(picture))) = picture else {
            return Ok(None);
        };
        let kind = picture.dict.get(b"Subtype").and_then(Object::as_name);
        if !matches!(kind, Ok(b"Image")) || picture.dict.has(b"ImageMask") {
            return Ok(None);
        }
        let mut dict = dictionary! {
            "Type" => "XObject",
            "Subtype" => "Image",
            "Width" => 1,
            "Height" => 1,
            "ColorSpace" => "DeviceGray",
            "BitsPerComponent" => 8,
        };
        for key in [b"SMask".as_slice(), b"Mask"] {
            if let Ok(opacity) = picture.dict.get(key) {
                dict.set(key, opacity.clone());
            }
        }
        Ok(Some(self.doc.add_object(Stream::new(dict, vec![255]))))
    }

    /// The opacity for a gradient that is drawn with these coordinates.
    fn take_below(&mut self, matrix: Matrix) -> Option<ObjectId> {
        let (below, opacity) = self.below.take()?;
        below.is_like(matrix).then_some(opacity)
    }

    /// Draw a shading with its opacity.
    fn shade(
        &mut self,
        shade: Operation,
        opacity: ObjectId,
        state: State,
        resources: &mut Dictionary,
    ) -> Result<Vec<Operation>, Error> {
        let Some(inverse) = state.matrix.inverse() else {
            return Ok(Vec::new());
        };
        let form = |space: &str| {
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Form",
                "BBox" => reals(&inverse.sides(state.clip)),
                "Group" => group(space),
            }
        };
        let mask = Drawing {
            operations: vec![Operation::new("sh", vec!["Sh".into()])],
            resources: dictionary! { "Shading" => dictionary! { "Sh" => opacity } },
        };
        let mask = self.add_form(form("DeviceGray"), mask)?;
        let settings = dictionary! { "SMask" => dictionary! { "S" => "Luminosity" } };
        if !state.has_soft_mask {
            let mut operations = vec![Operation::new("q", vec![])];
            operations.extend(self.set_mask(settings, mask, state.matrix, resources)?);
            operations.extend([shade, Operation::new("Q", vec![])]);
            return Ok(operations);
        }
        // There is only one soft mask at a time, so this one is for a group.
        let mut inner = resources.clone();
        let mut operations = self.set_mask(settings, mask, state.matrix, &mut inner)?;
        operations.push(shade);
        let group = Drawing {
            operations,
            resources: inner,
        };
        let group = self.add_form(form("DeviceRGB"), group)?;
        let name = self.add_resource(resources, "XObject", group.into())?;
        Ok(vec![draw(name)])
    }

    /// Use a form as the soft mask that it is for with this matrix.  What is drawn
    /// then has the same coordinates as before.
    fn set_mask(
        &mut self,
        mut settings: Dictionary,
        form: ObjectId,
        matrix: Matrix,
        resources: &mut Dictionary,
    ) -> Result<Vec<Operation>, Error> {
        let Some(inverse) = matrix.inverse() else {
            return Ok(Vec::new());
        };
        let inner = self.doc.get_object(form)?.as_stream()?.dict.clone();
        let place = own_matrix(&inner).then(matrix);
        let sides = floats(self.doc.dereference(inner.get(b"BBox")?)?.1.as_array()?);
        let sides = sides.try_into();
        let sides: Sides = sides.map_err(|_| Error::DictKey("BBox".into()))?;

        // The form within another one, which has the coordinates of the page.  So
        // patterns in it stay where they are.
        let mut plain = self.doc.get_object(form)?.as_stream()?.clone();
        plain.dict.remove(b"Matrix");
        plain.dict.remove(b"Group");
        let plain = self.doc.add_object(plain);
        let outer = Drawing {
            operations: vec![place.operation(), draw("Mask".into())],
            resources: dictionary! { "XObject" => dictionary! { "Mask" => plain } },
        };
        let mut dict = dictionary! {
            "Type" => "XObject",
            "Subtype" => "Form",
            "BBox" => reals(&place.sides(sides)),
        };
        let group = inner.get(b"Group").cloned();
        dict.set(
            "Group",
            group.unwrap_or_else(|_| dictionary! { "S" => "Transparency" }.into()),
        );
        let outer = self.add_form(dict, outer)?;

        let mask = self.doc.get_dict_in_dict(&settings, b"SMask")?;
        let mut mask = mask.clone();
        mask.set("G", outer);
        // What is outside of it is black, which is the default.  Quartz gives one
        // number for it where three are needed.
        mask.remove(b"BC");
        settings.set("SMask", mask);
        let settings = self.doc.add_object(settings);
        let name = self.add_resource(resources, "ExtGState", settings.into())?;
        Ok(vec![
            inverse.operation(),
            Operation::new("gs", vec![name]),
            matrix.operation(),
        ])
    }

    /// Give a resource a name that no other one of its kind has.
    fn add_resource(
        &self,
        resources: &mut Dictionary,
        kind: &str,
        value: Object,
    ) -> Result<Object, Error> {
        let known = self.doc.get_dict_in_dict(resources, kind.as_bytes());
        let mut all = known.cloned().unwrap_or_default();
        let name = (all.len()..)
            .map(|index| format!("Wk{index}"))
            .find(|name| !all.has(name.as_bytes()))
            .ok_or_else(|| Error::DictKey(kind.into()))?;
        all.set(name.clone(), value);
        resources.set(kind, all);
        Ok(Object::Name(name.into()))
    }

    fn add_form(&mut self, mut dict: Dictionary, drawing: Drawing) -> Result<ObjectId, Error> {
        dict.set("Resources", drawing.resources);
        self.add_stream(dict, &drawing.operations)
    }

    fn add_stream(
        &mut self,
        dict: Dictionary,
        operations: &[Operation],
    ) -> Result<ObjectId, Error> {
        let mut stream = Stream::new(dict, Content { operations }.encode()?);
        stream.compress()?;
        Ok(self.doc.add_object(stream))
    }
}

/// The red of these colours, if all of them have the green and the blue of one of our
/// gradients.  They are a byte each.
fn reds(colours: &[u8], rest: [u8; 2]) -> Option<Vec<u8>> {
    let is_ours = |colour: &[u8]| {
        let parts = colour.iter().skip(1).zip(rest);
        colour.len() == 3 && parts.into_iter().all(|(a, b)| a.abs_diff(b) <= 1)
    };
    let mut pixels = colours.chunks(3);
    (!colours.is_empty() && pixels.all(is_ours))
        .then(|| colours.iter().step_by(3).copied().collect())
}

/// What draws the last thing, at this index, where it is, and nothing else.
fn only_last(operations: &[Operation], at: usize) -> Vec<Operation> {
    let mut result = Vec::new();
    let mut is_text = false;
    for (index, operation) in operations.iter().enumerate() {
        match operation.operator.as_str() {
            "BT" => is_text = true,
            "ET" => is_text = false,
            _ if is_text && index != at => {}
            "sh" | "BI" | "BDC" | "BMC" | "EMC" | "MP" | "DP" => {}
            "Do" if index != at => {}
            // It can be a part of the clip.
            "f" | "F" | "f*" | "S" | "s" | "B" | "B*" | "b" | "b*" => {
                result.push(Operation::new("n", vec![]));
            }
            _ => result.push(operation.clone()),
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHADE: &str = "q 0.8 0 0 -0.8 40 1000 cm";

    /// A gradient as Quartz writes it: each colour is red, green and blue.
    fn gradient(doc: &mut Document, colours: &[[u8; 3]]) -> Object {
        let zero_to_one = || vec![0.into(), 1.into()];
        let function = dictionary! {
            "FunctionType" => 0,
            "BitsPerSample" => 8,
            "Size" => vec![(colours.len() as i64).into()],
            "Domain" => zero_to_one(),
            "Range" => [zero_to_one(), zero_to_one(), zero_to_one()].concat(),
        };
        let function = doc.add_object(Stream::new(function, colours.concat()));
        let shading = dictionary! {
            "ShadingType" => 2,
            "ColorSpace" => "DeviceRGB",
            "Coords" => reals(&[0.0, 0.0, 200.0, 0.0]),
            "Function" => function,
        };
        doc.add_object(shading).into()
    }

    fn opacity(red: u8) -> [u8; 3] {
        [red, OPACITY_GRADIENT[0], OPACITY_GRADIENT[1]]
    }

    fn form(doc: &mut Document, content: &str, resources: Dictionary) -> Object {
        let dict = dictionary! {
            "Subtype" => "Form",
            "BBox" => reals(&[40.0, 900.0, 200.0, 1000.0]),
            "Group" => group("DeviceRGB"),
            "Resources" => resources,
        };
        doc.add_object(Stream::new(dict, content.into())).into()
    }

    /// A document with a page that is scaled.
    fn document(mut doc: Document, content: &str, resources: Dictionary) -> Document {
        let content = format!("q 0.75 0 0 0.75 0 0 cm {content} Q");
        let content = doc.add_object(Stream::new(Dictionary::new(), content.into()));
        let pages = doc.new_object_id();
        let page = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages,
            "Contents" => content,
            "Resources" => resources,
            "MediaBox" => reals(&[0.0, 0.0, 595.0, 842.0]),
        });
        let kids = dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 };
        doc.set_object(pages, kids);
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", catalog);
        doc
    }

    /// What is drawn on the page, in the order of the forms, with the soft masks that
    /// are set for it and the coordinates that each is set with.
    fn drawn(doc: &Document) -> (Vec<String>, Vec<(Dictionary, Matrix)>) {
        fn follow(
            doc: &Document,
            drawing: Drawing,
            matrix: Matrix,
            operators: &mut Vec<String>,
            masks: &mut Vec<(Dictionary, Matrix)>,
        ) {
            let mut doc_copy = doc.clone();
            let rewriter = Rewriter {
                doc: &mut doc_copy,
                affected: HashMap::new(),
                ours: HashMap::new(),
                functions: HashMap::new(),
                forms: BTreeMap::new(),
                below: None,
            };
            let mut tracker = Tracker::new(matrix, [0.0, 0.0, 595.0, 842.0]);
            for operation in &drawing.operations {
                tracker.follow(operation);
                let name = name_of(operation);
                match operation.operator.as_str() {
                    "gs" => {
                        let mask = rewriter.setting(&drawing.resources, &name, b"SMask");
                        let mask = mask.and_then(|mask| mask.as_dict().ok());
                        masks.extend(mask.map(|mask| (mask.clone(), tracker.state.matrix)));
                    }
                    "Do" => {
                        let form = rewriter.find_form(&drawing.resources, &name).expect("form");
                        let inner = rewriter.read_form(form, &drawing.resources).expect("it");
                        follow(doc, inner, tracker.state.matrix, operators, masks);
                    }
                    "sh" | "f" => operators.push(operation.operator.clone()),
                    _ => {}
                }
            }
        }
        let page = doc.page_iter().next().expect("a page");
        let Some(Object::Dictionary(resources)) = inherited(doc, page, b"Resources") else {
            panic!("no resources");
        };
        let operations = Content::decode(&doc.get_page_content(page)).expect("content");
        let drawing = Drawing {
            operations: operations.operations,
            resources,
        };
        let (mut operators, mut masks) = Default::default();
        follow(doc, drawing, Matrix::IDENTITY, &mut operators, &mut masks);
        (operators, masks)
    }

    fn kind(mask: &Dictionary) -> String {
        let kind = mask.get(b"S").and_then(Object::as_name).expect("a kind");
        String::from_utf8_lossy(kind).into()
    }

    /// The colours of all gradients that are left.
    fn gradients(mut doc: Document) -> Vec<Vec<u8>> {
        doc.prune_objects();
        let streams = doc.objects.values().flat_map(Object::as_stream);
        let functions = streams.filter(|stream| stream.dict.has(b"FunctionType"));
        functions
            .map(|function| function.get_plain_content().expect("colours"))
            .collect()
    }

    #[test]
    fn a_gradient_gets_its_opacity() {
        let mut doc = Document::new();
        let below = gradient(&mut doc, &[opacity(255), opacity(128), opacity(0)]);
        let above = gradient(&mut doc, &[[255, 0, 0]; 3]);
        let mut doc = document(
            doc,
            &format!("{SHADE} /A sh Q {SHADE} /B sh Q"),
            dictionary! { "Shading" => dictionary! { "A" => below, "B" => above } },
        );
        assert!(rewrite(&mut doc).is_empty());

        let (operators, masks) = drawn(&doc);
        assert_eq!(operators, ["sh"]);
        let [(mask, matrix)] = &masks[..] else {
            panic!("{masks:?}");
        };
        assert_eq!(kind(mask), "Luminosity");
        assert!(matrix.is_like(Matrix::IDENTITY), "{matrix:?}");
        let mut left = gradients(doc);
        left.sort();
        assert_eq!(left, [[255, 0, 0].repeat(3), vec![255, 128, 0]]);
    }

    #[test]
    fn a_css_mask_becomes_a_soft_mask() {
        for (is_marked, expected) in [(true, 1), (false, 0)] {
            let mut doc = Document::new();
            let mark = match is_marked {
                true => [0, MASK_GRADIENT[0], MASK_GRADIENT[1]],
                false => [0; 3],
            };
            let mark = gradient(&mut doc, &[mark; 2]);
            let mask = form(
                &mut doc,
                &format!("{SHADE} /M sh Q 0 0 0 rg 40 900 50 50 re f"),
                dictionary! { "Shading" => dictionary! { "M" => mark } },
            );
            let element = form(
                &mut doc,
                "q 0 0 1 rg 40 900 160 100 re f Q q /Mask Do Q",
                dictionary! { "XObject" => dictionary! { "Mask" => mask } },
            );
            let resources = dictionary! { "XObject" => dictionary! { "E" => element } };
            let mut doc = document(doc, "/E Do", resources);
            assert!(rewrite(&mut doc).is_empty());

            let (operators, masks) = drawn(&doc);
            assert_eq!(masks.len(), expected);
            match masks.first() {
                // The mask is not painted any more.
                Some((mask, matrix)) => {
                    assert_eq!(operators, ["f"]);
                    assert_eq!(kind(mask), "Alpha");
                    assert!(matrix.is_like(Matrix::IDENTITY), "{matrix:?}");
                }
                None => assert_eq!(operators, ["f", "sh", "f"]),
            }
        }
    }

    #[test]
    fn a_mask_with_transparent_gradients_has_no_mask_itself() {
        let mut doc = Document::new();
        let mark = gradient(&mut doc, &[[0, MASK_GRADIENT[0], MASK_GRADIENT[1]]; 2]);
        let below = gradient(&mut doc, &[opacity(255), opacity(0)]);
        let above = gradient(&mut doc, &[[0; 3]; 2]);
        let mask = form(
            &mut doc,
            &format!("{SHADE} /M sh Q {SHADE} /A sh Q {SHADE} /B sh Q"),
            dictionary! { "Shading" => dictionary! { "M" => mark, "A" => below, "B" => above } },
        );
        let element = form(
            &mut doc,
            "q 0 0 1 rg 40 900 160 100 re f Q q /Mask Do Q",
            dictionary! { "XObject" => dictionary! { "Mask" => mask } },
        );
        let resources = dictionary! { "XObject" => dictionary! { "E" => element } };
        let mut doc = document(doc, "/E Do", resources);
        assert!(rewrite(&mut doc).is_empty());

        let (operators, masks) = drawn(&doc);
        assert_eq!(operators, ["f"]);
        assert_eq!(masks.len(), 1);
        assert_eq!(kind(&masks[0].0), "Luminosity");
        // Only the opacities are left of the three.
        assert_eq!(gradients(doc), [[255, 0]]);
    }

    #[test]
    fn a_soft_mask_is_set_in_the_coordinates_of_the_page() {
        let mut doc = Document::new();
        let mask = form(&mut doc, "1 g 0 0 50 50 re f", Dictionary::new());
        let id = mask.as_reference().expect("a reference");
        let dict = &mut doc
            .get_object_mut(id)
            .and_then(Object::as_stream_mut)
            .expect("it")
            .dict;
        dict.set("BBox", reals(&[0.0, 0.0, 50.0, 50.0]));
        dict.set("Matrix", reals(&[2.0, 0.0, 0.0, 2.0, 40.0, 900.0]));
        let mask = dictionary! { "S" => "Luminosity", "G" => mask, "BC" => vec![0.into()] };
        let settings = dictionary! { "Gs" => dictionary! { "SMask" => mask } };
        let mut doc = document(
            doc,
            "/Gs gs 40 900 160 100 re f",
            dictionary! { "ExtGState" => settings },
        );
        assert!(rewrite(&mut doc).is_empty());

        let (_, masks) = drawn(&doc);
        let (mask, matrix) = masks.first().expect("a mask");
        assert!(matrix.is_like(Matrix::IDENTITY), "{matrix:?}");
        let form = mask.get(b"G").and_then(Object::as_reference).expect("G");
        let form = &doc
            .get_object(form)
            .and_then(Object::as_stream)
            .expect("it")
            .dict;
        assert!(!form.has(b"Matrix"));
        let sides = form.get(b"BBox").and_then(Object::as_array).expect("BBox");
        assert_eq!(floats(sides), [30.0, 675.0, 105.0, 750.0]);
    }
}
