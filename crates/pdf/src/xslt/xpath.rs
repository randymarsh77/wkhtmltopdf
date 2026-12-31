//! The expressions in style sheets: XPath 1.0, and of XPath 2.0 `if`, `for`,
//! sequences and the functions for text.
//!
//! What it does not know is an error, never something else than was asked for.

use std::cmp::Ordering;
use std::rc::Rc;

use roxmltree::{Attribute, Node};

use super::Output;

pub(super) type Value<'a> = Vec<Item<'a>>;

/// A node of the document that is transformed, or a value.
#[derive(Clone, Debug)]
pub(super) enum Item<'a> {
    Node(Node<'a, 'a>),
    /// An attribute, by the element and its index there.
    Attribute(Node<'a, 'a>, usize),
    Text(String),
    Number(f64),
    Bool(bool),
    /// What a variable has that is not made by an expression.
    Tree(Rc<Vec<Output>>),
}

/// The variables that an expression can use.
#[derive(Clone, Default)]
pub(super) struct Scope<'a> {
    last: Variables<'a>,
    /// Those of the whole style sheet, which are before all others.
    globals: Variables<'a>,
}

/// A variable, and those before it.
type Variables<'a> = Option<Rc<Variable<'a>>>;

struct Variable<'a> {
    name: String,
    value: Value<'a>,
    before: Variables<'a>,
}

impl<'a> Scope<'a> {
    pub(super) fn with(&self, name: &str, value: Value<'a>) -> Self {
        let last = Variable {
            name: name.to_owned(),
            value,
            before: self.last.clone(),
        };
        Self {
            last: Some(Rc::new(last)),
            globals: self.globals.clone(),
        }
    }

    pub(super) fn with_global(&self, name: &str, value: Value<'a>) -> Self {
        let last = self.with(name, value).last;
        Self {
            globals: last.clone(),
            last,
        }
    }

    /// Without the variables of a template.
    pub(super) fn globals(&self) -> Self {
        Self {
            last: self.globals.clone(),
            globals: self.globals.clone(),
        }
    }

    fn get(&self, name: &str) -> Option<&Value<'a>> {
        let mut variables = &self.last;
        while let Some(variable) = variables {
            if variable.name == name {
                return Some(&variable.value);
            }
            variables = &variable.before;
        }
        None
    }
}

/// What an expression is evaluated for.
#[derive(Clone)]
pub(super) struct Context<'a> {
    pub(super) item: Item<'a>,
    /// Counted from 1.
    pub(super) position: usize,
    pub(super) size: usize,
    /// The item that the instruction is for, also within a predicate.
    pub(super) current: Item<'a>,
    pub(super) scope: Scope<'a>,
    /// The style sheet says that it is one of version 1.0.
    pub(super) is_old: bool,
}

impl<'a> Item<'a> {
    fn attribute(&self) -> Option<Attribute<'a, 'a>> {
        match self {
            Self::Attribute(owner, index) => owner.attributes().nth(*index),
            _ => None,
        }
    }

    /// The text of a node with all that is in it, or a value as text.
    pub(super) fn text(&self) -> String {
        match self {
            Self::Node(node) if node.is_element() || node.is_root() => {
                let texts = node.descendants().filter(Node::is_text);
                texts.filter_map(|text| text.text()).collect()
            }
            Self::Node(node) => match node.pi() {
                Some(pi) => pi.value.unwrap_or_default().to_owned(),
                None => node.text().unwrap_or_default().to_owned(),
            },
            Self::Attribute(..) => self
                .attribute()
                .map_or_else(String::new, |a| a.value().into()),
            Self::Text(text) => text.clone(),
            Self::Number(number) => number_text(*number),
            Self::Bool(value) => value.to_string(),
            Self::Tree(tree) => super::text_of(tree),
        }
    }

    pub(super) fn number(&self) -> f64 {
        match self {
            Self::Number(number) => *number,
            Self::Bool(value) => f64::from(u8::from(*value)),
            _ => self.text().trim().parse().unwrap_or(f64::NAN),
        }
    }

    pub(super) fn is_same(&self, other: &Self) -> bool {
        self.place().is_some() && self.place() == other.place()
    }

    /// Where a node is in the document.
    fn place(&self) -> Option<(u32, usize)> {
        match self {
            Self::Node(node) => Some((node.id().get(), 0)),
            Self::Attribute(owner, index) => Some((owner.id().get(), index + 1)),
            _ => None,
        }
    }

    fn name(&self) -> (Option<&'a str>, &'a str) {
        match self {
            Self::Node(node) if node.is_element() => {
                (node.tag_name().namespace(), node.tag_name().name())
            }
            Self::Node(node) => (None, node.pi().map_or("", |pi| pi.target)),
            Self::Attribute(..) => match self.attribute() {
                Some(attribute) => (attribute.namespace(), attribute.name()),
                None => (None, ""),
            },
            _ => (None, ""),
        }
    }
}

fn number_text(number: f64) -> String {
    if number.is_infinite() {
        return if number > 0.0 { "INF" } else { "-INF" }.into();
    }
    // Not "-0".
    (number + 0.0).to_string()
}

/// Whether a value counts as true.
pub(super) fn is_true(value: &[Item]) -> bool {
    match value {
        [] => false,
        [Item::Bool(value)] => *value,
        [Item::Number(number)] => *number != 0.0 && !number.is_nan(),
        [Item::Text(text)] => !text.is_empty(),
        _ => true,
    }
}

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub(super) enum Expr {
    Text(String),
    Number(f64),
    Variable(String),
    Context,
    Sequence(Vec<Expr>),
    Or(Box<[Expr; 2]>),
    And(Box<[Expr; 2]>),
    Compare(Comparison, Box<[Expr; 2]>),
    Range(Box<[Expr; 2]>),
    Arithmetic(Arithmetic, Box<[Expr; 2]>),
    Negate(Box<Expr>),
    Union(Box<[Expr; 2]>),
    If(Box<[Expr; 3]>),
    For(String, Box<[Expr; 2]>),
    Call(String, Vec<Expr>),
    Filter(Box<Expr>, Vec<Expr>),
    /// Steps from the root of the document, from the context, or from what an
    /// expression gives.
    Path(Start, Vec<Step>),
}

#[derive(Debug)]
pub(super) enum Start {
    Root,
    Context,
    Expr(Box<Expr>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Comparison {
    Equal,
    NotEqual,
    Less,
    LessOrEqual,
    Greater,
    GreaterOrEqual,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum Arithmetic {
    Add,
    Subtract,
    Multiply,
    Divide,
    DivideWhole,
    Remainder,
}

#[derive(Debug)]
pub(super) struct Step {
    pub(super) axis: Axis,
    pub(super) test: Test,
    pub(super) predicates: Vec<Expr>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Axis {
    Ancestor,
    AncestorOrSelf,
    Attribute,
    Child,
    Descendant,
    DescendantOrSelf,
    Following,
    FollowingSibling,
    Parent,
    Preceding,
    PrecedingSibling,
    Itself,
}

/// Which nodes of an axis a step takes.
#[derive(Debug)]
pub(super) enum Test {
    Any,
    Text,
    Comment,
    Instruction,
    Name {
        /// `None` if any will do.
        namespace: Option<Option<String>>,
        local: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    /// Also with a prefix, and with `*` instead of either part.
    Name(String),
    Variable(String),
    Text(String),
    Number(f64),
    Sign(&'static str),
}

/// Longer ones first.
const SIGNS: [&str; 24] = [
    "::", "//", "..", "!=", "<=", ">=", "(", ")", "[", "]", "/", "@", ",", "|", "+", "-", "*", "=",
    "<", ">", ".", ":", "?", "!",
];

fn is_name_start(c: char) -> bool {
    c.is_alphabetic() || c == '_'
}

fn is_name_part(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '\u{b7}')
}

fn read_name(text: &str) -> &str {
    let end = text.find(|c| !is_name_part(c)).unwrap_or(text.len());
    &text[..end]
}

/// A name with a prefix, if there is one.
fn read_full_name(text: &str) -> &str {
    let first = read_name(text).len();
    let Some(rest) = text[first..].strip_prefix(':') else {
        return &text[..first];
    };
    if rest.starts_with(is_name_start) {
        &text[..first + 1 + read_name(rest).len()]
    } else if rest.starts_with('*') {
        &text[..first + 2]
    } else {
        &text[..first]
    }
}

fn tokens(text: &str) -> Result<Vec<Token>, String> {
    let mut tokens = Vec::new();
    let mut rest = text.trim_start();
    while let Some(first) = rest.chars().next() {
        let next = rest[first.len_utf8()..].chars().next();
        let length = if matches!(first, '"' | '\'') {
            // A quote in the text is there twice.
            let mut value = String::new();
            let mut end = 1;
            loop {
                let inner = &rest[end..];
                let length = inner.find(first).ok_or("a text has no end")?;
                value += &inner[..length];
                end += length + 1;
                if !rest[end..].starts_with(first) {
                    break;
                }
                value.push(first);
                end += 1;
            }
            tokens.push(Token::Text(value));
            end
        } else if first.is_ascii_digit() || first == '.' && next.is_some_and(|c| c.is_ascii_digit())
        {
            let is_part = |c: char| c.is_ascii_digit() || c == '.';
            let end = rest.find(|c| !is_part(c)).unwrap_or(rest.len());
            let number = rest[..end].parse();
            tokens.push(Token::Number(
                number.map_err(|_| format!("{} is not a number", &rest[..end]))?,
            ));
            end
        } else if first == '$' {
            let name = read_full_name(rest[1..].trim_start());
            tokens.push(Token::Variable(name.to_owned()));
            rest.find(name).unwrap_or(1) + name.len()
        } else if is_name_start(first) {
            let name = read_full_name(rest);
            tokens.push(Token::Name(name.to_owned()));
            name.len()
        } else if rest.starts_with("*:") && !rest.starts_with("*::") {
            let name = read_name(&rest[2..]);
            tokens.push(Token::Name(format!("*:{name}")));
            2 + name.len()
        } else {
            let sign = SIGNS.into_iter().find(|sign| rest.starts_with(sign));
            let sign = sign.ok_or_else(|| format!("{first} is not expected"))?;
            tokens.push(Token::Sign(sign));
            sign.len()
        };
        rest = rest[length..].trim_start();
    }
    Ok(tokens)
}

struct Parser<'n> {
    tokens: Vec<Token>,
    next: usize,
    /// Says what a prefix stands for.
    element: Node<'n, 'n>,
}

/// Read an expression that `element` of the style sheet has.
pub(super) fn parse(text: &str, element: Node) -> Result<Expr, String> {
    let read = || {
        let mut parser = Parser {
            tokens: tokens(text)?,
            next: 0,
            element,
        };
        let expr = parser.sequence()?;
        match parser.peek() {
            None => Ok(expr),
            Some(token) => Err(format!("{} is not expected", token_text(token))),
        }
    };
    read().map_err(|e: String| format!("cannot read the expression \"{text}\": {e}"))
}

fn token_text(token: &Token) -> String {
    match token {
        Token::Name(text) => text.clone(),
        Token::Variable(name) => format!("${name}"),
        Token::Text(text) => format!("'{text}'"),
        Token::Number(number) => number.to_string(),
        Token::Sign(sign) => (*sign).to_owned(),
    }
}

type Parsed = Result<Expr, String>;

impl Parser<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.next)
    }

    fn is_sign(&self, ahead: usize, sign: &str) -> bool {
        matches!(self.tokens.get(self.next + ahead), Some(Token::Sign(s)) if *s == sign)
    }

    fn take_sign(&mut self, sign: &str) -> bool {
        let is_there = self.is_sign(0, sign);
        self.next += usize::from(is_there);
        is_there
    }

    fn take_name(&mut self, name: &str) -> bool {
        let is_there = matches!(self.peek(), Some(Token::Name(n)) if n == name);
        self.next += usize::from(is_there);
        is_there
    }

    fn expect(&mut self, sign: &str) -> Result<(), String> {
        if self.take_sign(sign) {
            return Ok(());
        }
        let found = self.peek().map_or("the end".into(), token_text);
        Err(format!("{found} is there instead of {sign}"))
    }

    /// Read operands with operators between them, from left to right.
    fn chain<T>(
        &mut self,
        operand: fn(&mut Self) -> Parsed,
        operator: fn(&mut Self) -> Option<T>,
        join: fn(T, Box<[Expr; 2]>) -> Expr,
    ) -> Parsed {
        let mut left = operand(self)?;
        while let Some(operator) = operator(self) {
            left = join(operator, Box::new([left, operand(self)?]));
        }
        Ok(left)
    }

    fn sequence(&mut self) -> Parsed {
        let first = self.single()?;
        if !self.is_sign(0, ",") {
            return Ok(first);
        }
        let mut all = vec![first];
        while self.take_sign(",") {
            all.push(self.single()?);
        }
        Ok(Expr::Sequence(all))
    }

    fn single(&mut self) -> Parsed {
        let next = self.tokens.get(self.next + 1);
        match (self.peek(), next) {
            (Some(Token::Name(name)), Some(Token::Sign("("))) if name == "if" => {
                self.next += 2;
                let condition = self.sequence()?;
                self.expect(")")?;
                if !self.take_name("then") {
                    return Err("if has no then".into());
                }
                let yes = self.single()?;
                if !self.take_name("else") {
                    return Err("if has no else".into());
                }
                Ok(Expr::If(Box::new([condition, yes, self.single()?])))
            }
            (Some(Token::Name(word)), Some(Token::Variable(_))) if word == "for" => {
                self.next += 1;
                self.loops()
            }
            _ => self.or(),
        }
    }

    /// What comes after `for`, or after a comma there.
    fn loops(&mut self) -> Parsed {
        let Some(Token::Variable(name)) = self.peek().cloned() else {
            return Err("for has no variable".into());
        };
        self.next += 1;
        if !self.take_name("in") {
            return Err("for has no in".into());
        }
        let items = self.single()?;
        let result = if self.take_sign(",") {
            self.loops()?
        } else if self.take_name("return") {
            self.single()?
        } else {
            return Err("for has no return".into());
        };
        Ok(Expr::For(name, Box::new([items, result])))
    }

    fn or(&mut self) -> Parsed {
        let operator = |p: &mut Self| p.take_name("or").then_some(());
        self.chain(Self::and, operator, |(), sides| Expr::Or(sides))
    }

    fn and(&mut self) -> Parsed {
        let operator = |p: &mut Self| p.take_name("and").then_some(());
        self.chain(Self::comparison, operator, |(), sides| Expr::And(sides))
    }

    fn comparison(&mut self) -> Parsed {
        let operator = |p: &mut Self| {
            let operators = [
                ("=", "eq", Comparison::Equal),
                ("!=", "ne", Comparison::NotEqual),
                ("<", "lt", Comparison::Less),
                ("<=", "le", Comparison::LessOrEqual),
                (">", "gt", Comparison::Greater),
                (">=", "ge", Comparison::GreaterOrEqual),
            ];
            let mut operators = operators.into_iter();
            let found = operators.find(|(sign, name, _)| p.take_sign(sign) || p.take_name(name));
            found.map(|(_, _, comparison)| comparison)
        };
        self.chain(Self::range, operator, Expr::Compare)
    }

    fn range(&mut self) -> Parsed {
        let operator = |p: &mut Self| p.take_name("to").then_some(());
        self.chain(Self::sum, operator, |(), sides| Expr::Range(sides))
    }

    fn sum(&mut self) -> Parsed {
        let operator = |p: &mut Self| {
            if p.take_sign("+") {
                Some(Arithmetic::Add)
            } else {
                p.take_sign("-").then_some(Arithmetic::Subtract)
            }
        };
        self.chain(Self::product, operator, Expr::Arithmetic)
    }

    fn product(&mut self) -> Parsed {
        let operator = |p: &mut Self| {
            if p.take_sign("*") {
                return Some(Arithmetic::Multiply);
            }
            let names = [
                ("div", Arithmetic::Divide),
                ("idiv", Arithmetic::DivideWhole),
                ("mod", Arithmetic::Remainder),
            ];
            let found = names.into_iter().find(|(name, _)| p.take_name(name));
            found.map(|(_, arithmetic)| arithmetic)
        };
        self.chain(Self::signed, operator, Expr::Arithmetic)
    }

    fn signed(&mut self) -> Parsed {
        if self.take_sign("-") {
            return Ok(Expr::Negate(Box::new(self.signed()?)));
        }
        if self.take_sign("+") {
            return self.signed();
        }
        let operator = |p: &mut Self| (p.take_sign("|") || p.take_name("union")).then_some(());
        self.chain(Self::path, operator, |(), sides| Expr::Union(sides))
    }

    fn path(&mut self) -> Parsed {
        let mut steps = Vec::new();
        let start = if self.take_sign("//") {
            steps.push(ANYWHERE);
            Start::Root
        } else if self.take_sign("/") {
            let is_step = match self.peek() {
                Some(Token::Name(_)) => true,
                Some(Token::Sign(sign)) => ["*", "@", ".", ".."].contains(sign),
                _ => false,
            };
            if !is_step {
                return Ok(Expr::Path(Start::Root, steps));
            }
            Start::Root
        } else if self.is_primary() {
            let primary = self.primary()?;
            let predicates = self.predicates()?;
            let primary = if predicates.is_empty() {
                primary
            } else {
                Expr::Filter(Box::new(primary), predicates)
            };
            if self.take_sign("//") {
                steps.push(ANYWHERE);
            } else if !self.take_sign("/") {
                return Ok(primary);
            }
            Start::Expr(Box::new(primary))
        } else {
            Start::Context
        };
        loop {
            steps.push(self.step()?);
            if self.take_sign("//") {
                steps.push(ANYWHERE);
            } else if !self.take_sign("/") {
                return Ok(Expr::Path(start, steps));
            }
        }
    }

    /// Whether something comes that is not a step of a path.
    fn is_primary(&self) -> bool {
        match self.peek() {
            Some(Token::Text(_) | Token::Number(_) | Token::Variable(_)) => true,
            Some(Token::Sign(sign)) => ["(", "."].contains(sign),
            Some(Token::Name(name)) => self.is_sign(1, "(") && node_test(name).is_none(),
            None => false,
        }
    }

    fn primary(&mut self) -> Parsed {
        let token = self.peek().cloned();
        self.next += 1;
        Ok(match token {
            Some(Token::Text(text)) => Expr::Text(text),
            Some(Token::Number(number)) => Expr::Number(number),
            Some(Token::Variable(name)) => Expr::Variable(name),
            Some(Token::Sign(".")) => Expr::Context,
            Some(Token::Name(name)) => {
                self.expect("(")?;
                Expr::Call(name, self.arguments()?)
            }
            // "("
            _ => match self.arguments()? {
                mut all if all.len() == 1 => all.remove(0),
                all => Expr::Sequence(all),
            },
        })
    }

    /// What is between parentheses, after the first of them.
    fn arguments(&mut self) -> Result<Vec<Expr>, String> {
        let mut all = Vec::new();
        if self.take_sign(")") {
            return Ok(all);
        }
        loop {
            all.push(self.single()?);
            if !self.take_sign(",") {
                self.expect(")")?;
                return Ok(all);
            }
        }
    }

    fn predicates(&mut self) -> Result<Vec<Expr>, String> {
        let mut predicates = Vec::new();
        while self.take_sign("[") {
            predicates.push(self.sequence()?);
            self.expect("]")?;
        }
        Ok(predicates)
    }

    fn step(&mut self) -> Result<Step, String> {
        let (axis, test) = if self.take_sign("..") {
            (Axis::Parent, Test::Any)
        } else if self.take_sign(".") {
            (Axis::Itself, Test::Any)
        } else {
            let axis = self.axis()?;
            (axis, self.test(axis)?)
        };
        Ok(Step {
            axis,
            test,
            predicates: self.predicates()?,
        })
    }

    fn axis(&mut self) -> Result<Axis, String> {
        if self.take_sign("@") {
            return Ok(Axis::Attribute);
        }
        let Some(Token::Name(name)) = self.peek() else {
            return Ok(Axis::Child);
        };
        if !self.is_sign(1, "::") {
            return Ok(Axis::Child);
        }
        let axis = match name.as_str() {
            "ancestor" => Axis::Ancestor,
            "ancestor-or-self" => Axis::AncestorOrSelf,
            "attribute" => Axis::Attribute,
            "child" => Axis::Child,
            "descendant" => Axis::Descendant,
            "descendant-or-self" => Axis::DescendantOrSelf,
            "following" => Axis::Following,
            "following-sibling" => Axis::FollowingSibling,
            "parent" => Axis::Parent,
            "preceding" => Axis::Preceding,
            "preceding-sibling" => Axis::PrecedingSibling,
            "self" => Axis::Itself,
            other => return Err(format!("the axis {other} is not supported")),
        };
        self.next += 2;
        Ok(axis)
    }

    fn test(&mut self, axis: Axis) -> Result<Test, String> {
        if self.take_sign("*") {
            return Ok(Test::Name {
                namespace: None,
                local: None,
            });
        }
        let Some(Token::Name(name)) = self.peek().cloned() else {
            let found = self.peek().map_or("the end".into(), token_text);
            return Err(format!("{found} is there instead of a name"));
        };
        self.next += 1;
        if self.take_sign("(") {
            self.expect(")")?;
            return node_test(&name).ok_or(format!("{name}() is not expected here"));
        }
        let any = |part: &str| (part != "*").then(|| part.to_owned());
        let (namespace, local) = match name.split_once(':') {
            Some(("*", local)) => (None, any(local)),
            Some((prefix, local)) => {
                let namespace = self.element.lookup_namespace_uri(Some(prefix));
                let namespace = namespace.ok_or(format!("the prefix {prefix} is not declared"))?;
                (Some(Some(namespace.to_owned())), any(local))
            }
            None if axis == Axis::Attribute => (Some(None), any(&name)),
            None => {
                let default = |e: Node| {
                    let own = e.attribute("xpath-default-namespace");
                    own.or_else(|| e.attribute((super::XSLT, "xpath-default-namespace")))
                        .map(str::to_owned)
                };
                let default = self.element.ancestors().find_map(default);
                (Some(default.filter(|uri| !uri.is_empty())), any(&name))
            }
        };
        Ok(Test::Name { namespace, local })
    }
}

const ANYWHERE: Step = Step {
    axis: Axis::DescendantOrSelf,
    test: Test::Any,
    predicates: Vec::new(),
};

/// The test that a name with parentheses is.
fn node_test(name: &str) -> Option<Test> {
    match name {
        "node" => Some(Test::Any),
        "text" => Some(Test::Text),
        "comment" => Some(Test::Comment),
        "processing-instruction" => Some(Test::Instruction),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Evaluating
// ---------------------------------------------------------------------------

type Evaluated<'a> = Result<Value<'a>, String>;

impl Expr {
    pub(super) fn evaluate<'a>(&self, context: &Context<'a>) -> Evaluated<'a> {
        let one = |item| Ok(vec![item]);
        match self {
            Self::Text(text) => one(Item::Text(text.clone())),
            Self::Number(number) => one(Item::Number(*number)),
            Self::Variable(name) => {
                let value = context.scope.get(name).cloned();
                value.ok_or(format!("there is no variable ${name}"))
            }
            Self::Context => one(context.item.clone()),
            Self::Sequence(all) => {
                let mut items = Vec::new();
                for expr in all {
                    items.extend(expr.evaluate(context)?);
                }
                Ok(items)
            }
            Self::Or(sides) => one(Item::Bool(
                sides[0].is_true(context)? || sides[1].is_true(context)?,
            )),
            Self::And(sides) => one(Item::Bool(
                sides[0].is_true(context)? && sides[1].is_true(context)?,
            )),
            Self::Compare(comparison, sides) => {
                let [left, right] = [sides[0].evaluate(context)?, sides[1].evaluate(context)?];
                let is_so = left.iter().any(|left| {
                    let mut right = right.iter();
                    right.any(|right| comparison.holds(left, right, context.is_old))
                });
                one(Item::Bool(is_so))
            }
            Self::Range(sides) => {
                let [from, to] = [&sides[0], &sides[1]].map(|side| side.number(context));
                let (Some(from), Some(to)) = (from?, to?) else {
                    return Ok(Vec::new());
                };
                // Enough for whatever a table of contents needs.
                if to - from > 1e6 {
                    return Err(format!("{from} to {to} is too long"));
                }
                let numbers = from as i64..=to as i64;
                Ok(numbers.map(|number| Item::Number(number as f64)).collect())
            }
            Self::Arithmetic(arithmetic, sides) => {
                let [left, right] = [&sides[0], &sides[1]].map(|side| side.number(context));
                let (Some(left), Some(right)) = (left?, right?) else {
                    return Ok(Vec::new());
                };
                one(Item::Number(match arithmetic {
                    Arithmetic::Add => left + right,
                    Arithmetic::Subtract => left - right,
                    Arithmetic::Multiply => left * right,
                    Arithmetic::Divide => left / right,
                    Arithmetic::DivideWhole => (left / right).trunc(),
                    Arithmetic::Remainder => left % right,
                }))
            }
            Self::Negate(expr) => {
                let number = expr.number(context)?;
                Ok(number.map(|n| Item::Number(-n)).into_iter().collect())
            }
            Self::Union(sides) => {
                let mut nodes = sides[0].evaluate(context)?;
                nodes.extend(sides[1].evaluate(context)?);
                in_order(nodes)
            }
            Self::If(parts) => {
                let is_so = parts[0].is_true(context)?;
                parts[if is_so { 1 } else { 2 }].evaluate(context)
            }
            Self::For(name, parts) => {
                let mut items = Vec::new();
                for item in parts[0].evaluate(context)? {
                    let context = Context {
                        scope: context.scope.with(name, vec![item]),
                        ..context.clone()
                    };
                    items.extend(parts[1].evaluate(&context)?);
                }
                Ok(items)
            }
            Self::Call(name, arguments) => call(name, arguments, context),
            Self::Filter(expr, predicates) => filter(expr.evaluate(context)?, predicates, context),
            Self::Path(start, steps) => follow(start, steps, context),
        }
    }

    pub(super) fn is_true(&self, context: &Context) -> Result<bool, String> {
        Ok(is_true(&self.evaluate(context)?))
    }

    /// The first item as a number, if there is one.
    fn number(&self, context: &Context) -> Result<Option<f64>, String> {
        Ok(self.evaluate(context)?.first().map(Item::number))
    }

    /// The first item as text, or nothing.
    fn text(&self, context: &Context) -> Result<String, String> {
        let value = self.evaluate(context)?;
        Ok(value.first().map(Item::text).unwrap_or_default())
    }
}

/// The nodes that a path leads to.
pub(super) fn follow<'a>(start: &Start, steps: &[Step], context: &Context<'a>) -> Evaluated<'a> {
    let mut nodes = match start {
        Start::Root => {
            let (Item::Node(node) | Item::Attribute(node, _)) = &context.item else {
                return Err("a path from the root needs a node".into());
            };
            vec![Item::Node(node.document().root())]
        }
        Start::Context => vec![context.item.clone()],
        Start::Expr(expr) => expr.evaluate(context)?,
    };
    for step in steps {
        let mut found = Vec::new();
        for node in &nodes {
            found.extend(step.take(node, context)?);
        }
        nodes = in_order(found)?;
    }
    Ok(nodes)
}

/// Nodes in the order of the document, each once.
fn in_order(nodes: Value) -> Evaluated {
    if nodes.iter().any(|node| node.place().is_none()) {
        return Err("something is not a node of the outline".into());
    }
    let mut nodes = nodes;
    nodes.sort_by_key(Item::place);
    nodes.dedup_by_key(|node| node.place());
    Ok(nodes)
}

fn filter<'a>(items: Value<'a>, predicates: &[Expr], context: &Context<'a>) -> Evaluated<'a> {
    let mut items = items;
    for predicate in predicates {
        let size = items.len();
        let mut kept = Vec::new();
        for (index, item) in items.into_iter().enumerate() {
            let position = index + 1;
            let value = predicate.evaluate(&Context {
                item: item.clone(),
                position,
                size,
                ..context.clone()
            })?;
            let is_kept = match value[..] {
                [Item::Number(number)] => number == position as f64,
                _ => is_true(&value),
            };
            if is_kept {
                kept.push(item);
            }
        }
        items = kept;
    }
    Ok(items)
}

impl Step {
    /// The nodes that this step leads to from one, the nearest first.
    fn take<'a>(&self, from: &Item<'a>, context: &Context<'a>) -> Evaluated<'a> {
        let mut nodes = self.axis.nodes(from)?;
        nodes.retain(|node| self.test.holds(node));
        filter(nodes, &self.predicates, context)
    }
}

impl Axis {
    fn nodes<'a>(self, from: &Item<'a>) -> Evaluated<'a> {
        let node = match (self, from) {
            (_, Item::Node(node)) => *node,
            (Self::Itself | Self::DescendantOrSelf, Item::Attribute(..)) => {
                return Ok(vec![from.clone()]);
            }
            (Self::Parent, Item::Attribute(owner, _)) => return Ok(vec![Item::Node(*owner)]),
            (Self::Ancestor | Self::AncestorOrSelf, Item::Attribute(owner, _)) => {
                let own = (self == Self::AncestorOrSelf).then(|| from.clone());
                let others = owner.ancestors().map(Item::Node);
                return Ok(own.into_iter().chain(others).collect());
            }
            (_, Item::Attribute(..)) => return Ok(Vec::new()),
            _ => return Err("a step of a path needs a node of the outline".into()),
        };
        let after = |node: Node<'a, 'a>| node.next_siblings().skip(1);
        let before = |node: Node<'a, 'a>| node.prev_siblings().skip(1);
        let nodes: Vec<Node> = match self {
            Self::Ancestor => node.ancestors().skip(1).collect(),
            Self::AncestorOrSelf => node.ancestors().collect(),
            Self::Attribute => {
                let indices = 0..node.attributes().count();
                return Ok(indices.map(|index| Item::Attribute(node, index)).collect());
            }
            Self::Child => node.children().collect(),
            Self::Descendant => node.descendants().skip(1).collect(),
            Self::DescendantOrSelf => node.descendants().collect(),
            Self::Following => {
                let siblings = node.ancestors().flat_map(after);
                siblings.flat_map(|sibling| sibling.descendants()).collect()
            }
            Self::FollowingSibling => after(node).collect(),
            Self::Parent => node.parent().into_iter().collect(),
            Self::Preceding => {
                let siblings = node.ancestors().flat_map(before);
                let all = siblings.flat_map(|sibling| {
                    let nodes: Vec<Node> = sibling.descendants().collect();
                    nodes.into_iter().rev()
                });
                all.collect()
            }
            Self::PrecedingSibling => before(node).collect(),
            Self::Itself => vec![node],
        };
        Ok(nodes.into_iter().map(Item::Node).collect())
    }
}

impl Test {
    pub(super) fn holds(&self, item: &Item) -> bool {
        let node = match item {
            Item::Node(node) => Some(node),
            _ => None,
        };
        match self {
            Self::Any => true,
            Self::Text => node.is_some_and(|node| node.is_text()),
            Self::Comment => node.is_some_and(|node| node.is_comment()),
            Self::Instruction => node.is_some_and(|node| node.is_pi()),
            Self::Name { namespace, local } => {
                let has_name = node.map_or(true, |node| node.is_element());
                let (own_namespace, own_local) = item.name();
                has_name
                    && namespace
                        .as_ref()
                        .map_or(true, |n| n.as_deref() == own_namespace)
                    && local.as_ref().map_or(true, |local| local == own_local)
            }
        }
    }
}

impl Comparison {
    fn holds(self, left: &Item, right: &Item, is_old: bool) -> bool {
        let is_bool = |item: &Item| matches!(item, Item::Bool(_));
        let is_number = |item: &Item| matches!(item, Item::Number(_));
        let is_equality = matches!(self, Self::Equal | Self::NotEqual);
        let order = if is_bool(left) || is_bool(right) {
            let [left, right] = [left, right].map(|side| is_true(std::slice::from_ref(side)));
            Some(left.cmp(&right))
        } else if is_number(left) || is_number(right) || is_old && !is_equality {
            left.number().partial_cmp(&right.number())
        } else {
            Some(left.text().cmp(&right.text()))
        };
        match self {
            Self::Equal => order == Some(Ordering::Equal),
            Self::NotEqual => order != Some(Ordering::Equal),
            Self::Less => order == Some(Ordering::Less),
            Self::LessOrEqual => matches!(order, Some(Ordering::Less | Ordering::Equal)),
            Self::Greater => order == Some(Ordering::Greater),
            Self::GreaterOrEqual => matches!(order, Some(Ordering::Greater | Ordering::Equal)),
        }
    }
}

// ---------------------------------------------------------------------------
// Functions
// ---------------------------------------------------------------------------

fn call<'a>(name: &str, arguments: &[Expr], context: &Context<'a>) -> Evaluated<'a> {
    let name = name.strip_prefix("fn:").unwrap_or(name);
    let count = arguments.len();
    let text = |index: usize| arguments[index].text(context);
    let items = |index: usize| arguments[index].evaluate(context);
    // Some are about the context if they get nothing else.
    let subject = || match arguments {
        [] => Ok(vec![context.item.clone()]),
        [expr, ..] => expr.evaluate(context),
    };
    let subject_text = || Ok::<_, String>(subject()?.first().map(Item::text).unwrap_or_default());
    let subject_name = || Ok::<_, String>(subject()?.first().map(Item::name).unwrap_or_default());
    let round = |round: fn(f64) -> f64| {
        let number = arguments[0].number(context)?;
        Ok(number.map(|n| Item::Number(round(n))).into_iter().collect())
    };
    let extreme = |wanted: Ordering| {
        let items = items(0)?;
        let is_better = |a: f64, b: f64| b.is_nan() || a.partial_cmp(&b) == Some(wanted);
        let numbers = items.iter().map(Item::number);
        let best = numbers.reduce(|a, b| if a.is_nan() || !is_better(b, a) { a } else { b });
        Ok(best.map(Item::Number).into_iter().collect())
    };

    let result = match (name, count) {
        ("position", 0) => Item::Number(context.position as f64),
        ("last", 0) => Item::Number(context.size as f64),
        ("current", 0) => context.current.clone(),
        ("true", 0) => Item::Bool(true),
        ("false", 0) => Item::Bool(false),
        ("not", 1) => Item::Bool(!arguments[0].is_true(context)?),
        ("boolean" | "xs:boolean", 1) => Item::Bool(arguments[0].is_true(context)?),
        ("exists", 1) => Item::Bool(!items(0)?.is_empty()),
        ("empty", 1) => Item::Bool(items(0)?.is_empty()),

        ("count", 1) => Item::Number(items(0)?.len() as f64),
        ("sum", 1) => Item::Number(items(0)?.iter().map(Item::number).sum()),
        ("avg", 1) => {
            let numbers: Vec<f64> = items(0)?.iter().map(Item::number).collect();
            if numbers.is_empty() {
                return Ok(Vec::new());
            }
            Item::Number(numbers.iter().sum::<f64>() / numbers.len() as f64)
        }
        ("min", 1) => return extreme(Ordering::Less),
        ("max", 1) => return extreme(Ordering::Greater),
        ("number", 0 | 1) | ("xs:double" | "xs:decimal" | "xs:float", 1) => {
            Item::Number(subject()?.first().map_or(f64::NAN, Item::number))
        }
        ("xs:integer" | "xs:int", 1) => return round(f64::trunc),
        ("abs", 1) => return round(f64::abs),
        ("floor", 1) => return round(f64::floor),
        ("ceiling", 1) => return round(f64::ceil),
        ("round", 1) => return round(|number| (number + 0.5).floor()),

        ("string", 0 | 1) | ("xs:string", 1) => Item::Text(subject_text()?),
        ("concat", 2..) => {
            let parts: Result<String, _> = (0..count).map(text).collect();
            Item::Text(parts?)
        }
        ("string-join", 1 | 2) => {
            let texts: Vec<String> = items(0)?.iter().map(Item::text).collect();
            let separator = if count == 2 { text(1)? } else { String::new() };
            Item::Text(texts.join(&separator))
        }
        ("contains", 2) => Item::Bool(text(0)?.contains(&text(1)?)),
        ("starts-with", 2) => Item::Bool(text(0)?.starts_with(&text(1)?)),
        ("ends-with", 2) => Item::Bool(text(0)?.ends_with(&text(1)?)),
        ("substring-before", 2) => {
            let (text, end) = (text(0)?, text(1)?);
            Item::Text(
                text.split_once(&end)
                    .map_or("", |(before, _)| before)
                    .into(),
            )
        }
        ("substring-after", 2) => {
            let (text, start) = (text(0)?, text(1)?);
            Item::Text(
                text.split_once(&start)
                    .map_or("", |(_, after)| after)
                    .into(),
            )
        }
        ("substring", 2 | 3) => {
            let number = |index: usize| {
                let number = arguments[index].number(context)?;
                Ok::<_, String>((number.unwrap_or(f64::NAN) + 0.5).floor())
            };
            let start = number(1)?;
            let end = if count == 3 {
                start + number(2)?
            } else {
                f64::INFINITY
            };
            let is_in = |position: f64| position >= start && position < end;
            let text = text(0)?;
            let characters = text.chars().zip(1..).filter(|(_, n)| is_in(f64::from(*n)));
            Item::Text(characters.map(|(character, _)| character).collect())
        }
        ("string-length", 0 | 1) => Item::Number(subject_text()?.chars().count() as f64),
        ("normalize-space", 0 | 1) => {
            let text = subject_text()?;
            Item::Text(text.split_whitespace().collect::<Vec<_>>().join(" "))
        }
        ("translate", 3) => {
            let from: Vec<char> = text(1)?.chars().collect();
            let to: Vec<char> = text(2)?.chars().collect();
            let translate = |c| match from.iter().position(|other| *other == c) {
                Some(index) => to.get(index).copied(),
                None => Some(c),
            };
            Item::Text(text(0)?.chars().filter_map(translate).collect())
        }
        ("upper-case", 1) => Item::Text(text(0)?.to_uppercase()),
        ("lower-case", 1) => Item::Text(text(0)?.to_lowercase()),

        ("local-name", 0 | 1) => Item::Text(subject_name()?.1.into()),
        // The outline has no prefixes.
        ("name", 0 | 1) => Item::Text(subject_name()?.1.into()),
        ("namespace-uri", 0 | 1) => Item::Text(subject_name()?.0.unwrap_or_default().into()),
        ("generate-id", 0 | 1) => {
            let place = subject()?.first().and_then(Item::place);
            Item::Text(place.map_or_else(String::new, |(node, own)| format!("id{node}-{own}")))
        }
        _ => {
            return Err(format!(
                "the function {name}() with {count} arguments is not supported"
            ));
        }
    };
    Ok(vec![result])
}
