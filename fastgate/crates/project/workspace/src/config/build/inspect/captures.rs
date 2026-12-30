//! Bind names on the left of a rule and resolve each use on the right.

use crate::config::build::{check::plain_glob, names::valid_name};
use crate::config::form::keys::words::Text;
use fastgate_diag::{Result, codes};
use std::collections::BTreeSet;

/// The parts of one path or value in reading order. A trailing slash stays in the text.
pub type Template = Vec<Part>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    /// Literal text, or glob syntax in a path.
    Text(String),
    /// A named part. Repeated occurrences stand for the same value.
    Capture(String),
}

#[derive(Clone, Copy)]
pub(super) enum Role {
    Bind,
    Use,
    Need,
}

#[derive(Default)]
pub(super) struct Names(BTreeSet<String>);

impl Names {
    pub(super) fn path(&mut self, at: &Text, role: Role) -> Result<Template> {
        let mut path = at.value.as_str();
        if path.split('/').any(|part| part == "..") {
            let why = "a rule path cannot use `../`. Write a path from the project root.";
            return Err(at.diagnostic(&codes::config::BAD_VALUE, why).boxed());
        }
        if let Some(local) = path.strip_prefix("./") {
            if !matches!(role, Role::Need) || local.is_empty() {
                let why = "use `./name` only in `needs` to start beside the matched file";
                return Err(at.diagnostic(&codes::config::BAD_VALUE, why).boxed());
            }
            // Validate the glob alone but retain the prefix for each match at any depth.
            path = local;
        }
        let path = path.strip_suffix('/').unwrap_or(path);
        plain_glob(path).map_err(|why| at.diagnostic(&codes::config::BAD_VALUE, why))?;
        self.text(at, role)
    }

    pub(super) fn text(&mut self, at: &Text, role: Role) -> Result<Template> {
        let bad = |why: &str| at.diagnostic(&codes::config::BAD_VALUE, why).boxed();
        let mut parts = Vec::new();
        let mut rest = at.value.as_str();
        if rest.trim().is_empty() {
            return Err(bad("write a nonempty value"));
        }
        while let Some(start) = rest.find(['<', '>']) {
            let (literal, capture) = rest.split_at(start);
            if !literal.is_empty() {
                parts.push(Part::Text(literal.to_owned()));
            }
            let Some((name, tail)) = capture.strip_prefix('<').and_then(|s| s.split_once('>'))
            else {
                return Err(bad("write a capture as `<name>`"));
            };
            if !valid_name(name) {
                return Err(bad(
                    "write a capture as `<name>` using letters, digits, - or _",
                ));
            }
            if matches!(role, Role::Bind) {
                self.0.insert(name.to_owned());
            } else if !self.0.contains(name) {
                return Err(bad(&format!(
                    "bind `<{name}>` in the rule's `folder`, `file` or `reads` first"
                )));
            }
            parts.push(Part::Capture(name.to_owned()));
            rest = tail;
        }
        if !rest.is_empty() {
            parts.push(Part::Text(rest.to_owned()));
        }
        Ok(parts)
    }
}
