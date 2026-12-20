//! Resolve module-loading attributes with the build facts we can prove.

use super::platform::Target;
use std::collections::BTreeSet;
use syn::{
    AttrStyle, Attribute, Expr, Lit, LitBool, MacroDelimiter, Meta, MetaList, Path, Token,
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
};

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
const TOOLS: &[&str] = &["rustfmt", "clippy", "rust_analyzer", "diagnostic"];

/// What one artifact's build is known to set.
pub(super) struct Facts<'a> {
    pub(super) features: &'a BTreeSet<String>,
    pub(super) test: bool,
    /// The target it was built for, when its build says.
    pub(super) target: Option<&'a Target>,
    /// Whether a name the target leaves unset is unset in the build too. A `--cfg` flag can set a
    /// name the target fixes beside the target's own value when the crate allows rustc's
    /// `explicit_builtin_cfgs_in_flags` lint, but no flag can unset one, so only an absence needs
    /// this.
    pub(super) absent_is_unset: bool,
}

/// The outer attributes of an item allow it to load, from this `#[path]` when one is set.
pub(super) fn loads(attributes: &[Attribute], facts: &Facts<'_>) -> Option<Option<String>> {
    check(attributes, facts, false)
}

/// The inner attributes of a file or inline module allow its items to compile.
pub(super) fn compiles(attributes: &[Attribute], facts: &Facts<'_>) -> bool {
    check(attributes, facts, true).is_some()
}

fn check(attributes: &[Attribute], facts: &Facts<'_>, inner: bool) -> Option<Option<String>> {
    let mut gate = Gate {
        facts,
        inner,
        path: None,
    };
    attributes
        .iter()
        .filter(|attr| matches!(attr.style, AttrStyle::Inner(_)) == inner)
        .all(|attr| gate.apply(&attr.meta))
        .then_some(gate.path)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Truth {
    Yes,
    No,
    Unknown,
}

struct Gate<'a> {
    facts: &'a Facts<'a>,
    inner: bool,
    path: Option<String>,
}

impl Gate<'_> {
    fn apply(&mut self, meta: &Meta) -> bool {
        match meta {
            Meta::List(args) if args.path.is_ident("cfg") => {
                list(args).is_some_and(|items| match items.as_slice() {
                    [predicate] => self.truth(predicate) == Truth::Yes,
                    _ => false,
                })
            }
            Meta::List(args) if args.path.is_ident("cfg_attr") => {
                let Some(items) = list(args) else {
                    return false;
                };
                let Some((predicate, attributes)) = items.split_first() else {
                    return false;
                };
                match self.truth(predicate) {
                    Truth::Yes => attributes.iter().all(|item| match item {
                        Item::Meta(meta) => self.apply(meta.as_ref()),
                        Item::Bool(_) => false,
                    }),
                    Truth::No => true,
                    Truth::Unknown => attributes.iter().all(|item| self.inert(item)),
                }
            }
            // rustc takes the first path after cfg_attr expands in place.
            Meta::NameValue(value) if value.path.is_ident("path") && !self.inner => {
                let Some(path) = string(&value.value) else {
                    return false;
                };
                self.path.get_or_insert(path);
                true
            }
            _ => inert_path(meta.path(), self.inner),
        }
    }

    /// Changes nothing about the module whether or not it applies.
    fn inert(&self, item: &Item) -> bool {
        let Item::Meta(meta) = item else {
            return false;
        };
        if let Meta::List(args) = meta.as_ref()
            && args.path.is_ident("cfg_attr")
        {
            return list(args)
                .is_some_and(|items| items.iter().skip(1).all(|item| self.inert(item)));
        }
        inert_path(meta.path(), self.inner)
    }

    /// An unobserved cfg can be enabled by flags. Only known facts can prove a module loads.
    fn truth(&self, item: &Item) -> Truth {
        match item {
            Item::Bool(true) => Truth::Yes,
            Item::Bool(false) => Truth::No,
            Item::Meta(meta) => match meta.as_ref() {
                Meta::Path(path) if path.is_ident("test") && self.facts.test => Truth::Yes,
                Meta::NameValue(value)
                    if value.path.is_ident("feature")
                        && string(&value.value)
                            .is_some_and(|f| self.facts.features.contains(&f)) =>
                {
                    Truth::Yes
                }
                Meta::List(args) => self.compound(args),
                Meta::Path(path) => self.fixed(path, None),
                Meta::NameValue(value) => match string(&value.value) {
                    Some(text) => self.fixed(&value.path, Some(&text)),
                    None => Truth::Unknown,
                },
            },
        }
    }

    /// What the target says of `name`, for the names only the target sets.
    fn fixed(&self, name: &Path, value: Option<&str>) -> Truth {
        let Some(name) = name.get_ident().map(ToString::to_string) else {
            return Truth::Unknown;
        };
        match self
            .facts
            .target
            .and_then(|target| target.sets(&name, value))
        {
            Some(true) => Truth::Yes,
            Some(false) if self.facts.absent_is_unset => Truth::No,
            Some(false) | None => Truth::Unknown,
        }
    }

    fn compound(&self, args: &MetaList) -> Truth {
        let Some(items) = list(args) else {
            return Truth::Unknown;
        };
        let mut values = items.iter().map(|item| self.truth(item));
        if args.path.is_ident("all") {
            values.fold(Truth::Yes, |all, value| match (all, value) {
                (Truth::No, _) | (_, Truth::No) => Truth::No,
                (Truth::Yes, Truth::Yes) => Truth::Yes,
                _ => Truth::Unknown,
            })
        } else if args.path.is_ident("any") {
            values.fold(Truth::No, |any, value| match (any, value) {
                (Truth::Yes, _) | (_, Truth::Yes) => Truth::Yes,
                (Truth::No, Truth::No) => Truth::No,
                _ => Truth::Unknown,
            })
        } else if args.path.is_ident("not") && items.len() == 1 {
            match values.next() {
                Some(Truth::Yes) => Truth::No,
                Some(Truth::No) => Truth::Yes,
                _ => Truth::Unknown,
            }
        } else {
            Truth::Unknown
        }
    }
}

fn inert_path(path: &Path, inner: bool) -> bool {
    INERT.iter().any(|name| path.is_ident(name))
        || inner && CRATE_LEVEL.iter().any(|name| path.is_ident(name))
        || path.leading_colon.is_none()
            && path.segments.len() > 1
            && path
                .segments
                .first()
                .is_some_and(|segment| TOOLS.iter().any(|tool| segment.ident == *tool))
}

enum Item {
    Meta(Box<Meta>),
    Bool(bool),
}

impl Parse for Item {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        if input.peek(LitBool) {
            return input
                .parse::<LitBool>()
                .map(|value| Self::Bool(value.value));
        }
        Ok(Self::Meta(Box::new(input.parse()?)))
    }
}

fn list(args: &MetaList) -> Option<Vec<Item>> {
    if !matches!(args.delimiter, MacroDelimiter::Paren(_)) {
        return None;
    }
    args.parse_args_with(Punctuated::<Item, Token![,]>::parse_terminated)
        .ok()
        .map(|items| items.into_iter().collect())
}

fn string(value: &Expr) -> Option<String> {
    match value {
        Expr::Lit(value) if value.attrs.is_empty() => match &value.lit {
            Lit::Str(value) => Some(value.value()),
            _ => None,
        },
        _ => None,
    }
}
