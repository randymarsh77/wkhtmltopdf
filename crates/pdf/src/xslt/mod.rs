//! Turns the outline into the HTML of the table of contents, with an XSLT style
//! sheet.
//!
//! The original does this with QtXmlPatterns, which knows a small part of
//! XSLT 2.0.  This knows the same instructions, and a few more.  What it does not
//! know is an error, where the original prints an empty page.  Browsers are
//! dropping their XSLT, and it was only ever version 1.0.

mod xpath;

use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::rc::Rc;

use roxmltree::{Document, Node, NodeId, ParsingOptions};

use xpath::{Axis, Context, Expr, Item, Scope, Start, Step, Test, Value};

/// The namespace of the instructions.
const XSLT: &str = "http://www.w3.org/1999/XSL/Transform";

/// How deep templates can call each other.  That is far more than an outline
/// needs, and less than what the stack has room for.
const MAX_DEPTH: usize = 1000;
const STACK_SIZE: usize = 64 << 20;

/// A part of the result.
#[derive(Debug, Clone)]
enum Output {
    Element {
        name: String,
        attributes: Vec<(String, String)>,
        children: Vec<Output>,
    },
    /// Of the element that it is directly in.
    Attribute(String, String),
    Text(String),
    Comment(String),
}

/// Transform an XML document with a style sheet to HTML.
pub(crate) fn transform(style: &str, source: &str) -> Result<String, String> {
    let run = || {
        let options = ParsingOptions {
            // For entities such as &nbsp;, which a style sheet has to declare.
            allow_dtd: true,
            ..ParsingOptions::default()
        };
        let style = Document::parse_with_options(style, options).map_err(|e| e.to_string())?;
        let source = Document::parse(source).map_err(|e| e.to_string())?;
        let output = StyleSheet::new(&style)?.transform(&source)?;
        // It says that this is UTF-8.
        let mut html = String::from("\u{feff}");
        write_html(&mut html, &output, false);
        Ok(html)
    };
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(STACK_SIZE);
        let thread = thread.spawn_scoped(scope, run).map_err(|e| e.to_string())?;
        let result = thread.join();
        result.unwrap_or_else(|_| Err("the style sheet could not be run".into()))
    })
}

// ---------------------------------------------------------------------------
// The style sheet
// ---------------------------------------------------------------------------

struct StyleSheet<'s> {
    document: &'s Document<'s>,
    /// In the order they are there.
    rules: Vec<Rule<'s>>,
    named: HashMap<&'s str, Node<'s, 's>>,
    is_old: bool,
    /// Those that were read, by the element they are in.
    expressions: RefCell<HashMap<(NodeId, String), Rc<Expr>>>,
}

/// A template and what it is for.
struct Rule<'s> {
    start: Start,
    steps: Vec<Step>,
    priority: f64,
    modes: Vec<&'s str>,
    template: Node<'s, 's>,
}

/// What a template or a loop is run for.
#[derive(Clone)]
struct Frame<'a> {
    context: Context<'a>,
    mode: String,
    depth: usize,
}

type Parameters<'a> = HashMap<String, Value<'a>>;

/// The name of an instruction, or `None` for other nodes.
fn instruction_name<'s>(node: Node<'s, 's>) -> Option<&'s str> {
    let name = node.tag_name();
    (name.namespace() == Some(XSLT)).then(|| name.name())
}

fn is_instruction(node: Node, name: &str) -> bool {
    node.tag_name().namespace() == Some(XSLT) && node.tag_name().name() == name
}

fn required<'s>(node: Node<'s, 's>, attribute: &str) -> Result<&'s str, String> {
    let missing = || format!("<xsl:{}> has no {attribute}", node.tag_name().name());
    node.attribute(attribute).ok_or_else(missing)
}

/// What is in an element without comments and the space between instructions.
fn content<'s>(node: Node<'s, 's>) -> impl Iterator<Item = Node<'s, 's>> {
    let keeps_space = is_instruction(node, "text");
    node.children().filter(move |child| {
        let is_space = |text: &str| text.trim_matches([' ', '\t', '\r', '\n']).is_empty();
        child.is_element()
            || child.is_text() && (keeps_space || !child.text().map_or(true, is_space))
    })
}

impl<'s> StyleSheet<'s> {
    fn new(document: &'s Document<'s>) -> Result<Self, String> {
        let root = document.root_element();
        if !["stylesheet", "transform"].contains(&instruction_name(root).unwrap_or_default()) {
            return Err("it is not an XSLT style sheet".into());
        }
        let version = root.attribute("version").and_then(|v| v.parse().ok());
        let mut sheet = Self {
            document,
            rules: Vec::new(),
            named: HashMap::new(),
            is_old: version.is_some_and(|version: f64| version < 2.0),
            expressions: RefCell::default(),
        };
        for node in root.children() {
            match instruction_name(node) {
                Some("template") => sheet
                    .add_template(node)
                    .map_err(|e| sheet.at_line(node, e))?,
                // The first four are about spaces and the form of the output, which
                // make no difference here.
                Some("output" | "strip-space" | "preserve-space" | "decimal-format")
                | Some("param" | "variable")
                | None => {}
                Some(name) => {
                    let message = format!("<xsl:{name}> is not supported");
                    return Err(sheet.at_line(node, message));
                }
            }
        }
        Ok(sheet)
    }

    /// Say where something is wrong, if that is not said yet.
    fn at_line(&self, node: Node, message: String) -> String {
        if message.starts_with("line ") {
            return message;
        }
        let row = self.document.text_pos_at(node.range().start).row;
        format!("line {row}: {message}")
    }

    fn add_template(&mut self, template: Node<'s, 's>) -> Result<(), String> {
        if let Some(name) = template.attribute("name") {
            self.named.insert(name, template);
        }
        let Some(pattern) = template.attribute("match") else {
            return Ok(());
        };
        let priority = match template.attribute("priority") {
            None => None,
            Some(text) => Some(
                text.parse()
                    .map_err(|_| format!("{text} is not a priority"))?,
            ),
        };
        let modes: Vec<&str> = match template.attribute("mode") {
            Some(modes) => modes.split_whitespace().collect(),
            None => vec!["#default"],
        };
        let mut patterns = vec![xpath::parse(pattern, template)?];
        while let Some(pattern) = patterns.pop() {
            let (start, steps) = match pattern {
                Expr::Union(sides) => {
                    // The first one is next.
                    patterns.extend(sides.into_iter().rev());
                    continue;
                }
                Expr::Path(start @ (Start::Root | Start::Context), steps) => (start, steps),
                _ => (Start::Context, Vec::new()),
            };
            let is_known = |step: &Step| {
                let is_link = matches!(step.test, Test::Any) && step.predicates.is_empty();
                matches!(step.axis, Axis::Child | Axis::Attribute)
                    || step.axis == Axis::DescendantOrSelf && is_link
            };
            if matches!(start, Start::Context) && steps.is_empty() || !steps.iter().all(is_known) {
                return Err("the pattern of the template is not supported".into());
            }
            self.rules.push(Rule {
                priority: priority.unwrap_or_else(|| default_priority(&start, &steps)),
                start,
                steps,
                modes: modes.clone(),
                template,
            });
        }
        Ok(())
    }

    /// An expression in `element`, which is read once.
    fn expression(&self, element: Node, text: &str) -> Result<Rc<Expr>, String> {
        let key = (element.id(), text.to_owned());
        if let Some(known) = self.expressions.borrow().get(&key) {
            return Ok(known.clone());
        }
        let expr = Rc::new(xpath::parse(text, element)?);
        self.expressions.borrow_mut().insert(key, expr.clone());
        Ok(expr)
    }

    fn transform<'a>(&self, source: &'a Document<'a>) -> Result<Vec<Output>, String> {
        let root = Item::Node(source.root());
        let mut frame = Frame {
            context: Context {
                item: root.clone(),
                position: 1,
                size: 1,
                current: root.clone(),
                scope: Scope::default(),
                is_old: self.is_old,
            },
            mode: "#default".into(),
            depth: 0,
        };
        self.add_globals(&mut frame)?;
        let mut output = Vec::new();
        self.apply(vec![root], &frame, &Parameters::new(), &mut output)?;
        element(String::new(), Vec::new(), output).map(|root| match root {
            Output::Element { children, .. } => children,
            other => vec![other],
        })
    }

    /// The variables of the whole style sheet, which can use each other in any
    /// order.
    fn add_globals(&self, frame: &mut Frame) -> Result<(), String> {
        let globals = self.document.root_element().children();
        let is_global =
            |node: &Node| is_instruction(*node, "variable") || is_instruction(*node, "param");
        let mut waiting: Vec<Node> = globals.filter(is_global).collect();
        while !waiting.is_empty() {
            let mut left = Vec::new();
            let mut problem = String::new();
            let count = waiting.len();
            for node in waiting {
                match self.value(node, frame) {
                    Ok(value) => {
                        let name = required(node, "name")?;
                        frame.context.scope = frame.context.scope.with_global(name, value);
                    }
                    Err(e) => {
                        problem = self.at_line(node, e);
                        left.push(node);
                    }
                }
            }
            if left.len() == count {
                return Err(problem);
            }
            waiting = left;
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Templates
    // -----------------------------------------------------------------------

    /// Run the template of each item.
    fn apply<'a>(
        &self,
        items: Vec<Item<'a>>,
        frame: &Frame<'a>,
        parameters: &Parameters<'a>,
        output: &mut Vec<Output>,
    ) -> Result<(), String> {
        let size = items.len();
        for (index, item) in items.into_iter().enumerate() {
            let frame = Frame {
                context: Context {
                    current: item.clone(),
                    item,
                    position: index + 1,
                    size,
                    ..frame.context.clone()
                },
                ..frame.clone()
            };
            if let Some(template) = self.find_template(&frame)? {
                self.call(template, &frame, parameters, output)?;
                continue;
            }
            // What the standard says for those without a template.
            match &frame.context.item {
                Item::Node(node) if node.is_element() || node.is_root() => {
                    let children = node.children().map(Item::Node).collect();
                    let frame = self.deeper(&frame)?;
                    self.apply(children, &frame, parameters, output)?;
                }
                Item::Node(node) if !node.is_text() => {}
                other => output.push(Output::Text(other.text())),
            }
        }
        Ok(())
    }

    fn find_template(&self, frame: &Frame) -> Result<Option<Node<'s, 's>>, String> {
        let mut best: Option<&Rule> = None;
        for rule in &self.rules {
            let is_mode = |mode: &&str| *mode == "#all" || *mode == frame.mode;
            // Of two with the same priority, the last one.
            if rule.modes.iter().any(is_mode)
                && best.map_or(true, |best| rule.priority >= best.priority)
                && rule.matches(&frame.context)?
            {
                best = Some(rule);
            }
        }
        Ok(best.map(|rule| rule.template))
    }

    fn deeper<'a>(&self, frame: &Frame<'a>) -> Result<Frame<'a>, String> {
        if frame.depth == MAX_DEPTH {
            return Err("the templates call each other without an end".into());
        }
        Ok(Frame {
            depth: frame.depth + 1,
            ..frame.clone()
        })
    }

    /// Run a template.  It does not see the variables of the one that calls it.
    fn call<'a>(
        &self,
        template: Node<'s, 's>,
        frame: &Frame<'a>,
        parameters: &Parameters<'a>,
        output: &mut Vec<Output>,
    ) -> Result<(), String> {
        let mut frame = self.deeper(frame)?;
        frame.context.scope = frame.context.scope.globals();
        for node in content(template).filter(|node| is_instruction(*node, "param")) {
            let name = required(node, "name")?;
            let value = match parameters.get(name) {
                Some(value) => value.clone(),
                None if node.attribute("required") == Some("yes") => {
                    let message = format!("the template needs the parameter {name}");
                    return Err(self.at_line(node, message));
                }
                None => {
                    let value = self.value(node, &frame);
                    value.map_err(|e| self.at_line(node, e))?
                }
            };
            frame.context.scope = frame.context.scope.with(name, value);
        }
        self.run(template, &frame, output)
    }

    /// What an instruction gives to the template that it calls.
    fn parameters<'a>(
        &self,
        node: Node<'s, 's>,
        frame: &Frame<'a>,
    ) -> Result<Parameters<'a>, String> {
        let given = content(node).filter(|child| is_instruction(*child, "with-param"));
        given
            .map(|child| {
                let name = required(child, "name")?;
                Ok((name.to_owned(), self.value(child, frame)?))
            })
            .collect()
    }

    // -----------------------------------------------------------------------
    // Instructions
    // -----------------------------------------------------------------------

    /// Run what is in an element.
    fn run<'a>(
        &self,
        parent: Node<'s, 's>,
        frame: &Frame<'a>,
        output: &mut Vec<Output>,
    ) -> Result<(), String> {
        let mut frame = frame.clone();
        for node in content(parent) {
            let result = if is_instruction(node, "variable") {
                required(node, "name").and_then(|name| {
                    let value = self.value(node, &frame)?;
                    frame.context.scope = frame.context.scope.with(name, value);
                    Ok(())
                })
            } else {
                self.run_one(node, &frame, output)
            };
            result.map_err(|e| self.at_line(node, e))?;
        }
        Ok(())
    }

    fn run_one<'a>(
        &self,
        node: Node<'s, 's>,
        frame: &Frame<'a>,
        output: &mut Vec<Output>,
    ) -> Result<(), String> {
        let context = &frame.context;
        if node.is_text() {
            output.push(Output::Text(node.text().unwrap_or_default().to_owned()));
            return Ok(());
        }
        let Some(name) = instruction_name(node) else {
            return self.copy_literal(node, frame, output);
        };
        if node.attribute("disable-output-escaping") == Some("yes") {
            return Err("disable-output-escaping is not supported".into());
        }
        let content_of = |node| {
            let mut content = Vec::new();
            self.run(node, frame, &mut content)?;
            Ok::<_, String>(content)
        };
        match name {
            // Their parent has done them.
            "param" | "sort" | "with-param" => {}
            // Something to read for whoever runs it, unless it is the end.
            "message" => {
                if node.attribute("terminate") == Some("yes") {
                    return Err(text_of(&content_of(node)?));
                }
            }
            "text" => output.push(Output::Text(
                content(node).filter_map(|text| text.text()).collect(),
            )),
            "comment" => output.push(Output::Comment(text_of(&content_of(node)?))),
            "value-of" => output.push(Output::Text(self.joined(node, frame, " ")?)),
            "attribute" => {
                let name = self.name(node, frame)?;
                let separator = if node.has_attribute("select") {
                    " "
                } else {
                    ""
                };
                output.push(Output::Attribute(
                    name,
                    self.joined(node, frame, separator)?,
                ));
            }
            "element" => {
                let name = self.name(node, frame)?;
                output.push(element(name, Vec::new(), content_of(node)?)?);
            }
            "copy" => match &context.item {
                Item::Node(own) if own.is_element() => {
                    let name = own.tag_name().name().to_owned();
                    output.push(element(name, Vec::new(), content_of(node)?)?);
                }
                Item::Node(own) if own.is_root() => output.extend(content_of(node)?),
                other => copy(std::slice::from_ref(other), output),
            },
            "copy-of" | "sequence" => {
                let items = self.expression(node, required(node, "select")?)?;
                copy(&items.evaluate(context)?, output);
            }
            "if" => {
                let test = self.expression(node, required(node, "test")?)?;
                if test.is_true(context)? {
                    self.run(node, frame, output)?;
                }
            }
            "choose" => {
                for case in content(node) {
                    let is_chosen = match instruction_name(case) {
                        Some("when") => {
                            let test = self.expression(case, required(case, "test")?)?;
                            test.is_true(context)?
                        }
                        Some("otherwise") => true,
                        _ => return Err("<xsl:choose> has something other than cases".into()),
                    };
                    if is_chosen {
                        return self.run(case, frame, output);
                    }
                }
            }
            "for-each" => {
                let items = self.expression(node, required(node, "select")?)?;
                let items = self.sorted(items.evaluate(context)?, node, frame)?;
                let size = items.len();
                for (index, item) in items.into_iter().enumerate() {
                    let context = Context {
                        current: item.clone(),
                        item,
                        position: index + 1,
                        size,
                        ..context.clone()
                    };
                    let frame = Frame {
                        context,
                        ..frame.clone()
                    };
                    self.run(node, &frame, output)?;
                }
            }
            "apply-templates" => {
                let select = node.attribute("select").unwrap_or("node()");
                let items = self.expression(node, select)?.evaluate(context)?;
                let items = self.sorted(items, node, frame)?;
                let mode = match node.attribute("mode") {
                    Some("#current") => frame.mode.clone(),
                    other => other.unwrap_or("#default").to_owned(),
                };
                let parameters = self.parameters(node, frame)?;
                let frame = Frame {
                    mode,
                    ..frame.clone()
                };
                self.apply(items, &frame, &parameters, output)?;
            }
            "call-template" => {
                let name = required(node, "name")?;
                let template = self.named.get(name);
                let template = template.ok_or(format!("there is no template {name}"))?;
                let parameters = self.parameters(node, frame)?;
                self.call(*template, frame, &parameters, output)?;
            }
            other => return Err(format!("<xsl:{other}> is not supported")),
        }
        Ok(())
    }

    /// Put an element of the style sheet that is no instruction in the output.
    fn copy_literal(
        &self,
        node: Node<'s, 's>,
        frame: &Frame,
        output: &mut Vec<Output>,
    ) -> Result<(), String> {
        let mut attributes = Vec::new();
        for attribute in node.attributes() {
            let prefix = match attribute.namespace() {
                Some(XSLT) if attribute.name() == "use-attribute-sets" => {
                    return Err("xsl:use-attribute-sets is not supported".into());
                }
                // It is for whoever reads the style sheet.
                Some(XSLT) => continue,
                Some("http://www.w3.org/1999/xlink") => "xlink:",
                Some("http://www.w3.org/XML/1998/namespace") => "xml:",
                _ => "",
            };
            let name = format!("{prefix}{}", attribute.name());
            attributes.push((name, self.fill(node, attribute.value(), frame)?));
        }
        let mut children = Vec::new();
        self.run(node, frame, &mut children)?;
        output.push(element(
            node.tag_name().name().to_owned(),
            attributes,
            children,
        )?);
        Ok(())
    }

    /// The value of a variable or a parameter.
    fn value<'a>(&self, node: Node<'s, 's>, frame: &Frame<'a>) -> Result<Value<'a>, String> {
        if let Some(select) = node.attribute("select") {
            return self.expression(node, select)?.evaluate(&frame.context);
        }
        let mut content = Vec::new();
        self.run(node, frame, &mut content)?;
        Ok(vec![if content.is_empty() {
            Item::Text(String::new())
        } else {
            Item::Tree(Rc::new(content))
        }])
    }

    /// The text that an instruction selects or contains.
    fn joined(&self, node: Node<'s, 's>, frame: &Frame, separator: &str) -> Result<String, String> {
        let mut items = self.value(node, frame)?;
        let separator = match node.attribute("separator") {
            Some(separator) => self.fill(node, separator, frame)?,
            None if self.is_old => {
                items.truncate(1);
                String::new()
            }
            None => separator.to_owned(),
        };
        let texts: Vec<String> = items.iter().map(Item::text).collect();
        Ok(texts.join(&separator))
    }

    /// The name that an instruction gives to an element or an attribute.
    fn name(&self, node: Node<'s, 's>, frame: &Frame) -> Result<String, String> {
        let name = self.fill(node, required(node, "name")?, frame)?;
        let is_wrong = |c: char| c.is_whitespace() || "\"'<>/=".contains(c);
        if name.is_empty() || name.contains(is_wrong) {
            return Err(format!("\"{name}\" is not a name"));
        }
        Ok(name)
    }

    /// Replace the expressions in braces.
    fn fill(&self, element: Node, text: &str, frame: &Frame) -> Result<String, String> {
        let mut filled = String::new();
        let mut rest = text;
        while let Some(start) = rest.find(['{', '}']) {
            filled += &rest[..start];
            let brace = &rest[start..=start];
            rest = &rest[start + 1..];
            if let Some(after) = rest.strip_prefix(brace) {
                filled += brace;
                rest = after;
                continue;
            }
            if brace == "}" {
                return Err(format!("\"{text}\" has a }} without a {{"));
            }
            let mut quote = None;
            let end = rest.find(|c| {
                match quote {
                    Some(open) if open == c => quote = None,
                    Some(_) => {}
                    None if c == '"' || c == '\'' => quote = Some(c),
                    None => return c == '}',
                }
                false
            });
            let end = end.ok_or_else(|| format!("\"{text}\" has a {{ without a }}"))?;
            let expr = self.expression(element, &rest[..end])?;
            let mut items = expr.evaluate(&frame.context)?;
            items.truncate(if self.is_old { 1 } else { usize::MAX });
            let texts: Vec<String> = items.iter().map(Item::text).collect();
            filled += &texts.join(" ");
            rest = &rest[end + 1..];
        }
        Ok(filled + rest)
    }

    /// Sort items as the `<xsl:sort>` in an instruction say.
    fn sorted<'a>(
        &self,
        items: Value<'a>,
        node: Node<'s, 's>,
        frame: &Frame<'a>,
    ) -> Result<Value<'a>, String> {
        let sorts: Vec<Node> = content(node)
            .filter(|child| is_instruction(*child, "sort"))
            .collect();
        if sorts.is_empty() {
            return Ok(items);
        }
        let size = items.len();
        let mut keyed = Vec::new();
        for (index, item) in items.into_iter().enumerate() {
            let context = Context {
                current: item.clone(),
                item: item.clone(),
                position: index + 1,
                size,
                ..frame.context.clone()
            };
            let mut keys = Vec::new();
            for sort in &sorts {
                let select = sort.attribute("select").unwrap_or(".");
                let key = self.expression(*sort, select)?.evaluate(&context)?;
                let key = key.into_iter().next().unwrap_or(Item::Text(String::new()));
                keys.push(match sort.attribute("data-type") {
                    Some("number") => Item::Number(key.number()),
                    _ => key,
                });
            }
            keyed.push((keys, item));
        }
        let mut is_descending = Vec::new();
        for sort in &sorts {
            let order = sort.attribute("order").unwrap_or_default();
            is_descending.push(self.fill(*sort, order, frame)? == "descending");
        }
        keyed.sort_by(|(left, _), (right, _)| {
            let keys = left.iter().zip(right).zip(&is_descending);
            let orders = keys.map(|((left, right), is_descending)| {
                let order = match (left, right) {
                    (Item::Number(left), Item::Number(right)) => {
                        // What is not a number comes first.
                        let missing = right.is_nan().cmp(&left.is_nan());
                        left.partial_cmp(right).unwrap_or(missing)
                    }
                    _ => left.text().cmp(&right.text()),
                };
                if *is_descending {
                    order.reverse()
                } else {
                    order
                }
            });
            orders.fold(Ordering::Equal, Ordering::then)
        });
        Ok(keyed.into_iter().map(|(_, item)| item).collect())
    }
}

impl Rule<'_> {
    /// Whether the template is for the item of the context.
    fn matches(&self, context: &Context) -> Result<bool, String> {
        let item = &context.item;
        let Some(last) = self.steps.last() else {
            return Ok(matches!(item, Item::Node(node) if node.is_root()));
        };
        let (node, is_attribute) = match item {
            Item::Node(node) => (*node, false),
            Item::Attribute(owner, _) => (*owner, true),
            _ => return Ok(false),
        };
        let is_kind = (last.axis == Axis::Attribute) == is_attribute && !node.is_root();
        if !is_kind || !last.test.holds(item) {
            return Ok(false);
        }
        if let (Start::Context, [step]) = (&self.start, &self.steps[..]) {
            if step.predicates.is_empty() {
                return Ok(true);
            }
        }
        // Somewhere above it, there is a node from which the pattern leads to it.
        let above = node.ancestors().skip(usize::from(!is_attribute));
        for start in above {
            let context = Context {
                item: Item::Node(start),
                ..context.clone()
            };
            let found = xpath::follow(&self.start, &self.steps, &context)?;
            if found.iter().any(|other| other.is_same(item)) {
                return Ok(true);
            }
            if matches!(self.start, Start::Root) {
                break;
            }
        }
        Ok(false)
    }
}

/// The more a pattern says, the more it counts.
fn default_priority(start: &Start, steps: &[Step]) -> f64 {
    match (start, steps) {
        (Start::Root, []) => -0.5,
        (Start::Context, [step]) if step.predicates.is_empty() => match &step.test {
            Test::Name {
                local: Some(_),
                namespace: Some(_),
            } => 0.0,
            Test::Name {
                local: None,
                namespace: None,
            } => -0.5,
            Test::Name { .. } => -0.25,
            _ => -0.5,
        },
        _ => 0.5,
    }
}

// ---------------------------------------------------------------------------
// The result
// ---------------------------------------------------------------------------

/// Make an element of what was made in it.
fn element(
    name: String,
    mut attributes: Vec<(String, String)>,
    content: Vec<Output>,
) -> Result<Output, String> {
    let mut children = Vec::new();
    for part in content {
        match part {
            Output::Attribute(attribute, _) if name.is_empty() || !children.is_empty() => {
                return Err(format!(
                    "the attribute {attribute} is not at the start of an element"
                ));
            }
            Output::Attribute(name, value) => {
                attributes.retain(|(other, _)| *other != name);
                attributes.push((name, value));
            }
            Output::Text(text) if text.is_empty() => {}
            other => children.push(other),
        }
    }
    Ok(Output::Element {
        name,
        attributes,
        children,
    })
}

/// Copy items to the output: nodes with all that is in them, others as text.
fn copy(items: &[Item], output: &mut Vec<Output>) {
    let mut was_value = false;
    for item in items {
        let is_value = matches!(item, Item::Text(_) | Item::Number(_) | Item::Bool(_));
        if is_value && std::mem::replace(&mut was_value, is_value) {
            output.push(Output::Text(" ".into()));
        }
        match item {
            Item::Tree(tree) => output.extend(tree.iter().cloned()),
            Item::Node(node) => output.extend(copy_node(*node)),
            Item::Attribute(owner, index) => {
                let attribute = owner.attributes().nth(*index);
                output.extend(
                    attribute.map(|a| Output::Attribute(a.name().into(), a.value().into())),
                );
            }
            value => output.push(Output::Text(value.text())),
        }
    }
}

fn copy_node(node: Node) -> Vec<Output> {
    if node.is_root() {
        return node.children().flat_map(copy_node).collect();
    }
    let text = || node.text().unwrap_or_default().to_owned();
    if node.is_text() {
        return vec![Output::Text(text())];
    }
    if node.is_comment() {
        return vec![Output::Comment(text())];
    }
    if !node.is_element() {
        return Vec::new();
    }
    let attributes = node.attributes();
    vec![Output::Element {
        name: node.tag_name().name().to_owned(),
        attributes: attributes
            .map(|a| (a.name().into(), a.value().into()))
            .collect(),
        children: node.children().flat_map(copy_node).collect(),
    }]
}

fn text_of(output: &[Output]) -> String {
    let texts = output.iter().map(|part| match part {
        Output::Text(text) => text.clone(),
        Output::Element { children, .. } => text_of(children),
        Output::Attribute(..) | Output::Comment(_) => String::new(),
    });
    texts.collect()
}

/// Write it as HTML and not, as the original does, as XML, in which an empty
/// `<script/>` hides the rest of the page.  Neither writes a document type, so
/// engines lay it out in quirks mode.
fn write_html(html: &mut String, output: &[Output], is_raw: bool) {
    const EMPTY: [&str; 13] = [
        "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source",
        "track", "wbr",
    ];
    let escape = |text: &str| text.replace('&', "&amp;").replace('<', "&lt;");
    for part in output {
        match part {
            Output::Element {
                name,
                attributes,
                children,
            } => {
                *html += &format!("<{name}");
                for (name, value) in attributes {
                    *html += &format!(" {name}=\"{}\"", escape(value).replace('"', "&quot;"));
                }
                *html += ">";
                if children.is_empty() && EMPTY.contains(&name.as_str()) {
                    continue;
                }
                write_html(html, children, ["script", "style"].contains(&name.as_str()));
                *html += &format!("</{name}>");
            }
            Output::Text(text) if is_raw => *html += text,
            Output::Text(text) => *html += &escape(text),
            Output::Comment(text) => *html += &format!("<!--{}-->", text.replace("--", "- -")),
            // Every one is in an element: see `element`.
            Output::Attribute(..) => {}
        }
    }
}

#[cfg(test)]
mod tests;
