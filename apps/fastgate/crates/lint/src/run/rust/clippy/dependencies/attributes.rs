//! Whether rustc loads a module, and from where, as far as its attributes can prove it.
//!
//! A `cfg` predicate is true only when its value is known: a literal, a feature Cargo enabled for
//! this artifact, or `test` in a test build. Flags fastgate does not see can add any name but never
//! remove one, so every other name, and a false one, stays unknown. An attribute outside the lists
//! below could be a macro that removes or moves the module. Either way the module earns no credit,
//! because a wrong credit looks like a checked file.

use std::collections::BTreeSet;
use tree_sitter::Node;

/// Attributes that never change whether or where a module loads.
const INERT: &[&str] = &[
    "allow",
    "warn",
    "deny",
    "forbid",
    "expect",
    "doc",
    "deprecated",
    "must_use",
    "macro_use",
    "no_implicit_prelude",
    "debugger_visualizer",
];
/// Crate-level settings, inert in an inner attribute.
const CRATE_LEVEL: &[&str] = &[
    "feature",
    "no_std",
    "no_main",
    "no_builtins",
    "recursion_limit",
    "type_length_limit",
    "crate_type",
    "crate_name",
    "windows_subsystem",
];
/// Tool namespaces rustc reserves for inert attributes.
const TOOLS: &[&str] = &["rustfmt", "clippy", "rust_analyzer", "diagnostic"];

/// What one artifact's build is known to set.
pub(super) struct Facts<'a> {
    pub(super) features: &'a BTreeSet<String>,
    pub(super) test: bool,
}

/// The outer attributes of an item allow it to load, from this `#[path]` when one is set.
pub(super) fn loads(
    attributes: &[Node<'_>],
    text: &[u8],
    facts: &Facts<'_>,
) -> Option<Option<String>> {
    let mut gate = Gate {
        text,
        facts,
        inner: false,
        path: None,
    };
    for node in attributes {
        let meta = attribute(node.named_child(0)?, text)?;
        if !gate.apply(&meta) {
            return None;
        }
    }
    Some(gate.path)
}

/// The inner attributes directly in `body` let its items compile.
pub(super) fn compiles(body: Node<'_>, text: &[u8], facts: &Facts<'_>) -> bool {
    let mut gate = Gate {
        text,
        facts,
        inner: true,
        path: None,
    };
    let mut cursor = body.walk();
    body.named_children(&mut cursor)
        .filter(|node| node.kind() == "inner_attribute_item")
        .all(|node| {
            node.named_child(0)
                .and_then(|attribute_node| attribute(attribute_node, text))
                .is_some_and(|meta| gate.apply(&meta))
        })
}

/// One attribute's meta item, read from tree-sitter's nodes.
enum Meta<'t> {
    Word(String),
    /// `name = value`, with the value when it is a plain string.
    Value(String, Option<String>),
    /// `name(...)`, with its unparsed token tree.
    List(String, Node<'t>),
    Bool(bool),
}

impl Meta<'_> {
    fn name(&self) -> Option<&str> {
        match self {
            Self::Word(name) | Self::Value(name, _) | Self::List(name, _) => Some(name),
            Self::Bool(_) => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Truth {
    Yes,
    No,
    Unknown,
}

struct Gate<'a> {
    text: &'a [u8],
    facts: &'a Facts<'a>,
    inner: bool,
    path: Option<String>,
}

impl Gate<'_> {
    /// Applies one attribute. False means the module may not load where the walk would look.
    fn apply(&mut self, meta: &Meta<'_>) -> bool {
        match (meta.name(), meta) {
            (Some("cfg"), Meta::List(_, tree)) => {
                list(*tree, self.text).is_some_and(|items| match items.as_slice() {
                    [predicate] => self.truth(predicate) == Truth::Yes,
                    _ => false,
                })
            }
            (Some("cfg_attr"), Meta::List(_, tree)) => {
                let Some(items) = list(*tree, self.text) else {
                    return false;
                };
                let Some((predicate, attributes)) = items.split_first() else {
                    return false;
                };
                match self.truth(predicate) {
                    Truth::Yes => attributes.iter().all(|meta| self.apply(meta)),
                    Truth::No => true,
                    Truth::Unknown => attributes.iter().all(|meta| self.inert(meta)),
                }
            }
            // rustc takes the first `path`, after `cfg_attr` expands in place.
            (Some("path"), Meta::Value(_, Some(path))) if !self.inner => {
                self.path.get_or_insert_with(|| path.clone());
                true
            }
            _ => self.inert(meta),
        }
    }

    /// Changes nothing about the module whether or not it applies.
    fn inert(&self, meta: &Meta<'_>) -> bool {
        let Some(name) = meta.name() else {
            return false;
        };
        if let (Meta::List(_, tree), "cfg_attr") = (meta, name) {
            return list(*tree, self.text)
                .is_some_and(|items| items.iter().skip(1).all(|meta| self.inert(meta)));
        }
        INERT.contains(&name)
            || self.inner && CRATE_LEVEL.contains(&name)
            || name
                .split_once("::")
                .is_some_and(|(tool, _)| TOOLS.contains(&tool))
    }

    fn truth(&self, predicate: &Meta<'_>) -> Truth {
        match predicate {
            Meta::Bool(true) => Truth::Yes,
            Meta::Bool(false) => Truth::No,
            Meta::Word(name) if name == "test" && self.facts.test => Truth::Yes,
            Meta::Value(name, Some(feature))
                if name == "feature" && self.facts.features.contains(feature) =>
            {
                Truth::Yes
            }
            Meta::List(name, tree) => {
                let Some(items) = list(*tree, self.text) else {
                    return Truth::Unknown;
                };
                let mut values = items.iter().map(|item| self.truth(item));
                match (name.as_str(), items.len()) {
                    ("all", _) => values.fold(Truth::Yes, |all, value| match (all, value) {
                        (Truth::No, _) | (_, Truth::No) => Truth::No,
                        (Truth::Yes, Truth::Yes) => Truth::Yes,
                        _ => Truth::Unknown,
                    }),
                    ("any", _) => values.fold(Truth::No, |any, value| match (any, value) {
                        (Truth::Yes, _) | (_, Truth::Yes) => Truth::Yes,
                        (Truth::No, Truth::No) => Truth::No,
                        _ => Truth::Unknown,
                    }),
                    ("not", 1) => match values.next() {
                        Some(Truth::Yes) => Truth::No,
                        Some(Truth::No) => Truth::Yes,
                        _ => Truth::Unknown,
                    },
                    _ => Truth::Unknown,
                }
            }
            _ => Truth::Unknown,
        }
    }
}

/// The meta item of an `attribute` node.
fn attribute<'t>(node: Node<'t>, text: &[u8]) -> Option<Meta<'t>> {
    if node.kind() != "attribute" {
        return None;
    }
    let path = node.named_child(0)?.utf8_text(text).ok()?;
    let name: String = path.chars().filter(|c| !c.is_whitespace()).collect();
    if let Some(arguments) = node.child_by_field_name("arguments") {
        return Some(Meta::List(name, arguments));
    }
    if let Some(value) = node.child_by_field_name("value") {
        return Some(Meta::Value(name, string(value, text)));
    }
    Some(Meta::Word(name))
}

/// The comma-separated meta items inside a parenthesised token tree.
fn list<'t>(tree: Node<'t>, text: &[u8]) -> Option<Vec<Meta<'t>>> {
    let mut cursor = tree.walk();
    let tokens: Vec<_> = tree.children(&mut cursor).collect();
    let inside = match tokens.as_slice() {
        [open, inside @ .., close] if open.kind() == "(" && close.kind() == ")" => inside,
        _ => return None,
    };
    let mut items = Vec::new();
    let mut parts = inside.split(|token| token.kind() == "," && !token.is_named());
    let last = parts.next_back().filter(|part| !part.is_empty());
    for part in parts.chain(last) {
        items.push(meta(part, text)?);
    }
    Some(items)
}

/// One meta item from tokens: a literal, a path, `path = value` or `path(...)`.
fn meta<'t>(tokens: &[Node<'t>], text: &[u8]) -> Option<Meta<'t>> {
    if let [literal] = tokens
        && literal.kind() == "boolean_literal"
    {
        return Some(Meta::Bool(literal.utf8_text(text).ok()? == "true"));
    }
    let mut name = String::new();
    let mut rest = tokens;
    loop {
        let (segment, tail) = rest.split_first()?;
        if segment.kind() != "identifier" {
            return None;
        }
        name.push_str(segment.utf8_text(text).ok()?);
        match tail.split_first() {
            Some((separator, tail)) if separator.kind() == "::" => {
                name.push_str("::");
                rest = tail;
            }
            _ => {
                rest = tail;
                break;
            }
        }
    }
    match rest {
        [] => Some(Meta::Word(name)),
        [tree] if tree.kind() == "token_tree" => Some(Meta::List(name, *tree)),
        [equals, value] if equals.kind() == "=" => Some(Meta::Value(name, string(*value, text))),
        [equals, ..] if equals.kind() == "=" => Some(Meta::Value(name, None)),
        _ => None,
    }
}

/// The text of a plain string literal. An escape or a byte string reads as no value.
fn string(node: Node<'_>, text: &[u8]) -> Option<String> {
    let raw = node.utf8_text(text).ok()?;
    let mut cursor = node.walk();
    let mut parts = node.named_children(&mut cursor);
    match node.kind() {
        "string_literal" if raw.starts_with('"') && raw.len() >= 2 => parts
            .all(|part| part.kind() == "string_content")
            .then(|| raw[1..raw.len() - 1].to_owned()),
        "raw_string_literal" if raw.starts_with('r') => parts
            .next()
            .filter(|content| content.kind() == "string_content")
            .and_then(|content| content.utf8_text(text).ok())
            .map(str::to_owned),
        _ => None,
    }
}
