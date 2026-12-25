//! The code that no tool looks at although nobody wrote so: its boundary has no lint or no type
//! check, because the project has no such tool. No check can tell of it, so the gate and a lone
//! check do.

use super::{Kind, coverage};
use fastgate_workspace::boundary::{Tracking, is_code};
use fastgate_workspace::check::Language;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::{Fate, Pattern, SelectionKind, trace};
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// The most boundaries of one kind of check that the line names before it counts the rest.
const SHOWN: usize = 5;

/// The boundaries without a lint, and those without a type check.
#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::commands) struct NoTool([BTreeSet<String>; 2]);

const KINDS: [Kind; 2] = [Kind::Lint, Kind::Typecheck];

impl NoTool {
    /// Every boundary that has none.
    pub(in crate::commands) fn everywhere(loaded: &Loaded) -> Self {
        Self(KINDS.map(|kind| absent(loaded, kind).map(str::to_owned).collect()))
    }

    /// The boundaries that have none and hold code among `files`.
    pub(in crate::commands) fn among<'a>(
        loaded: &Loaded,
        files: impl IntoIterator<Item = (&'a str, Tracking)>,
    ) -> Self {
        let every = Self::everywhere(loaded);
        let mut found = Self::default();
        if every.is_empty() {
            return found;
        }
        for (path, tracking) in files {
            let mut owners = None;
            for kind in KINDS {
                if !counts(loaded, kind, path) {
                    continue;
                }
                let owners = owners.get_or_insert_with(|| owners_of(loaded, path, tracking));
                let every = kind.of(&every.0);
                let mut asked = asked(loaded, kind, owners).peekable();
                if asked.peek().is_some() && asked.all(|owner| every.contains(owner)) {
                    let named = owners.iter().filter(|owner| every.contains(*owner));
                    found.0[kind as usize].extend(named.cloned());
                }
            }
        }
        found
    }

    /// The same for one kind of check alone.
    pub(super) fn only(mut self, kind: Kind) -> Self {
        for other in KINDS {
            if other != kind {
                self.0[other as usize].clear();
            }
        }
        self
    }

    pub(in crate::commands) fn is_empty(&self) -> bool {
        self.0.iter().all(BTreeSet::is_empty)
    }

    /// Whether it names a boundary for the check called `name`.
    pub(in crate::commands) fn names(&self, name: &str) -> bool {
        let of = |kind: &Kind| kind.name() == name && !kind.of(&self.0).is_empty();
        KINDS.iter().any(of)
    }

    /// One line for all of them, or nothing.
    pub(in crate::commands) fn text(&self) -> String {
        self.line().map_or_else(String::new, |line| line + "\n")
    }

    fn line(&self) -> Option<String> {
        let of = |kind: Kind| {
            let boundaries = kind.of(&self.0);
            (!boundaries.is_empty()).then(|| format!("{} of {}", kind.name(), listed(boundaries)))
        };
        let said: Vec<String> = KINDS.into_iter().filter_map(of).collect();
        (!said.is_empty()).then(|| format!("no tool in the project: {}", said.join("; ")))
    }

    pub(in crate::commands) fn document(&self) -> Value {
        let of = |kind: Kind| {
            let boundaries = kind.of(&self.0).iter();
            boundaries.map(move |boundary| json!({"check": kind.name(), "boundary": boundary}))
        };
        let checks: Vec<Value> = KINDS.into_iter().flat_map(of).collect();
        json!({"checks": checks, "line": self.line()})
    }
}

fn listed(boundaries: &BTreeSet<String>) -> String {
    let shown = boundaries.iter().take(SHOWN);
    let shown: Vec<String> = shown
        .map(|name| crate::runview::verdict::single_line(name).to_string())
        .collect();
    let shown = shown.join(", ");
    match boundaries.len().saturating_sub(SHOWN) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// Whether what no check of `kind` looked at in `path` needs no word of the rung: the line above
/// says it, or a command of the boundary's own did the work. `left_out` is the glob that leaves the
/// file out, and one that a person wrote below `except` always needs the word.
pub(super) fn explains(loaded: &Loaded, kind: Kind, path: &str, left_out: &Pattern) -> bool {
    if !is_of_a_boundary(loaded, left_out) {
        return false;
    }
    let owners = owners_of(loaded, path, Tracking::Untracked);
    let own = |owner: &String| {
        absent(loaded, kind).any(|name| name == owner) || has_command(loaded, kind, owner)
    };
    let mut asked = asked(loaded, kind, &owners).peekable();
    asked.peek().is_some() && asked.all(own)
}

/// The boundaries of a file that have a word on this kind of check. One without a language, such as
/// that of the browser tests in the folder of an app, has none unless a command does it.
fn asked<'a>(
    loaded: &'a Loaded,
    kind: Kind,
    owners: &'a [String],
) -> impl Iterator<Item = &'a String> {
    owners
        .iter()
        .filter(move |owner| loaded.has_language(owner) || has_command(loaded, kind, owner))
}

/// Whether the glob stands in the `paths` of a boundary. A boundary without a check leaves those out.
pub(in crate::commands) fn is_of_a_boundary(loaded: &Loaded, glob: &Pattern) -> bool {
    let mut rules = loaded.config.model.rules.iter();
    rules.any(|rule| rule.paths.contains(glob))
}

fn absent(loaded: &Loaded, kind: Kind) -> impl Iterator<Item = &str> {
    let every = loaded.absent().iter();
    let of = every.filter(move |absent| absent.rung == kind.unit_rung());
    of.map(|absent| absent.boundary.as_str())
}

/// Whether the gate starts a command of the project that does this check for the boundary.
fn has_command(loaded: &Loaded, kind: Kind, boundary: &str) -> bool {
    loaded.config.model.targets.iter().any(|(name, target)| {
        let own = || loaded.project.target.get(name)?.value.boundary.as_ref();
        target.rung == kind.unit_rung()
            && target.selection != SelectionKind::OptIn
            && !loaded.config.checks.contains_key(name)
            && own().is_some_and(|own| own.value == boundary)
    })
}

/// Whether a check of `kind` would look at the file. One that is gone has nothing to look at.
fn counts(loaded: &Loaded, kind: Kind, path: &str) -> bool {
    let code = match Language::of_path(path) {
        Some(_) => coverage::needs_check(kind, loaded, path).unwrap_or(true),
        None => is_code(path),
    };
    code && std::fs::symlink_metadata(loaded.root.join(path)).is_ok()
}

/// Every boundary that has the file.
fn owners_of(loaded: &Loaded, path: &str, tracking: Tracking) -> Vec<String> {
    let Ok(traced) = trace(&loaded.compiled, path, tracking) else {
        return Vec::new();
    };
    let first = match traced.fate {
        Fate::Owned { owner, .. } => Some(owner),
        _ => None,
    };
    let more = traced.also_owned.into_iter().map(|(_, owner)| owner);
    first.into_iter().chain(more).collect()
}

#[cfg(test)]
mod tests {
    use super::{Kind, NoTool};

    fn of(lint: usize, types: usize) -> NoTool {
        let named = |n| (1..=n).map(|at| format!("b{at}")).collect();
        NoTool([named(lint), named(types)])
    }

    #[test]
    fn one_line_names_each_kind_with_its_boundaries_and_counts_the_rest() {
        assert_eq!(of(0, 0).text(), "");
        assert_eq!(of(1, 0).text(), "no tool in the project: lint of b1\n");
        assert_eq!(
            of(7, 2).text(),
            "no tool in the project: lint of b1, b2, b3, b4, b5 and 2 more; typecheck of b1, b2\n"
        );
        let types = of(1, 1).only(Kind::Typecheck);
        assert_eq!(types.text(), "no tool in the project: typecheck of b1\n");
        assert!(types.names("typecheck") && !types.names("lint"));
    }
}
