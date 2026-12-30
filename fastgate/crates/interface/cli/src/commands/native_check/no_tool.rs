//! The code that no tool looks at although nobody wrote so: its boundary has no lint, format or
//! type check, because the tool or its project file is missing. The gate and a
//! lone check do.

use super::{Kind, coverage};
use fastgate_workspace::boundary::{Tracking, is_code};
use fastgate_workspace::check::Language;
use fastgate_workspace::config::{Absent, Lack, Loaded};
use fastgate_workspace::select::{Fate, Pattern, Rung, SelectionKind, trace};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// The most boundaries of one kind of check that the line names before it counts the rest.
const SHOWN: usize = 5;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Slot {
    Lint = 0,
    Format = 1,
    Typecheck = 2,
}

impl Slot {
    const fn name(self) -> &'static str {
        match self {
            Self::Lint => "lint",
            Self::Format => "format",
            Self::Typecheck => "typecheck",
        }
    }

    const fn rung(self) -> Rung {
        match self {
            Self::Lint => Rung::Lint,
            Self::Format => Rung::Format,
            Self::Typecheck => Rung::Typecheck,
        }
    }

    const fn kind(self) -> Kind {
        match self {
            Self::Lint | Self::Format => Kind::Lint,
            Self::Typecheck => Kind::Typecheck,
        }
    }
}

const SLOTS: [Slot; 3] = [Slot::Lint, Slot::Format, Slot::Typecheck];

/// Each unchecked boundary and, when the tool is present, the missing project file.
type Missing = BTreeMap<String, Option<&'static str>>;

/// The boundaries without a lint, those without a format check, and those without a type check.
#[derive(Debug, Default, PartialEq, Eq)]
pub(in crate::commands) struct NoTool([Missing; 3]);

impl NoTool {
    /// A standalone request needs the cause even for a check left out of the gate.
    pub(super) fn unavailable(loaded: &Loaded, kind: Kind) -> Self {
        let mut missing = Self::everywhere(loaded).only(kind);
        if kind == Kind::Typecheck {
            for (name, file) in loaded.missing_type_projects() {
                missing.0[Slot::Typecheck as usize].insert(name.to_owned(), Some(file));
            }
        }
        missing
    }

    /// Every boundary that has none.
    pub(in crate::commands) fn everywhere(loaded: &Loaded) -> Self {
        Self(SLOTS.map(|slot| {
            absent(loaded, slot.rung())
                .map(|item| {
                    let file = match &item.why {
                        Lack::Project(name) => Some(*name),
                        _ => None,
                    };
                    (item.boundary.clone(), file)
                })
                .collect()
        }))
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
            for slot in SLOTS {
                if !counts(loaded, slot.kind(), path) {
                    continue;
                }
                let owners = owners.get_or_insert_with(|| owners_of(loaded, path, tracking));
                let every = &every.0[slot as usize];
                let mut asked = asked(loaded, slot.rung(), owners).peekable();
                if asked.peek().is_some() && asked.all(|owner| every.contains_key(owner)) {
                    let named = owners.iter().filter_map(|owner| every.get_key_value(owner));
                    found.0[slot as usize].extend(named.map(|(name, file)| (name.clone(), *file)));
                }
            }
        }
        found
    }

    /// The same for one kind of check alone.
    pub(super) fn only(mut self, kind: Kind) -> Self {
        for slot in SLOTS {
            if slot.kind() != kind {
                self.0[slot as usize].clear();
            }
        }
        self
    }

    pub(in crate::commands) fn is_empty(&self) -> bool {
        self.0.iter().all(BTreeMap::is_empty)
    }

    /// Whether it names a boundary for the check called `name`.
    pub(in crate::commands) fn names(&self, name: &str) -> bool {
        let of = |slot: &Slot| slot.name() == name && !self.0[*slot as usize].is_empty();
        SLOTS.iter().any(of)
    }

    /// One line for all of them, or nothing.
    pub(in crate::commands) fn text(&self) -> String {
        self.line().map_or_else(String::new, |line| line + "\n")
    }

    pub(super) fn line(&self) -> Option<String> {
        let of = |slot: Slot| {
            let boundaries = &self.0[slot as usize];
            (!boundaries.is_empty()).then(|| format!("{} of {}", slot.name(), listed(boundaries)))
        };
        let said: Vec<String> = SLOTS.into_iter().filter_map(of).collect();
        let missing_file = self
            .0
            .iter()
            .any(|group| group.values().any(Option::is_some));
        let why = if missing_file {
            "not checked"
        } else {
            "no tool in the project"
        };
        (!said.is_empty()).then(|| format!("{why}: {}", said.join("; ")))
    }

    pub(in crate::commands) fn document(&self) -> Value {
        let of = |slot: Slot| {
            let boundaries = self.0[slot as usize].keys();
            boundaries.map(move |boundary| json!({"check": slot.name(), "boundary": boundary}))
        };
        let checks: Vec<Value> = SLOTS.into_iter().flat_map(of).collect();
        json!({"checks": checks, "line": self.line()})
    }
}

fn listed(boundaries: &Missing) -> String {
    let shown = boundaries.iter().take(SHOWN);
    let shown: Vec<String> = shown
        .map(|(name, file)| {
            let name = crate::runview::verdict::single_line(name);
            match file {
                Some(file) => format!("{name} (no {file} here or above)"),
                None => name,
            }
        })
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
    let rung = kind.unit_rung();
    let owners = owners_of(loaded, path, Tracking::Untracked);
    let own = |owner: &String| {
        absent(loaded, rung).any(|item| &item.boundary == owner) || has_command(loaded, rung, owner)
    };
    let mut asked = asked(loaded, rung, &owners).peekable();
    asked.peek().is_some() && asked.all(own)
}

/// The boundaries of a file that have a word on this kind of check. One without a language, such as
/// that of the browser tests in the folder of an app, has none unless a command does it.
fn asked<'a>(
    loaded: &'a Loaded,
    rung: Rung,
    owners: &'a [String],
) -> impl Iterator<Item = &'a String> {
    owners
        .iter()
        .filter(move |owner| loaded.has_language(owner) || has_command(loaded, rung, owner))
}

/// Whether the glob stands in the `paths` of a boundary. A boundary without a check leaves those out.
pub(in crate::commands) fn is_of_a_boundary(loaded: &Loaded, glob: &Pattern) -> bool {
    let mut rules = loaded.config.model.rules.iter();
    rules.any(|rule| rule.paths.contains(glob))
}

fn absent(loaded: &Loaded, rung: Rung) -> impl Iterator<Item = &Absent> {
    loaded.absent().iter().filter(move |item| item.rung == rung)
}

/// Whether the gate starts a command of the project that does this check for the boundary.
fn has_command(loaded: &Loaded, rung: Rung, boundary: &str) -> bool {
    loaded.config.model.targets.iter().any(|(name, target)| {
        let own = || loaded.project.target.get(name)?.value.boundary.as_ref();
        target.rung == rung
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

    fn of(lint: usize, format: usize, types: usize) -> NoTool {
        let named = |n| (1..=n).map(|at| (format!("b{at}"), None)).collect();
        NoTool([named(lint), named(format), named(types)])
    }

    #[test]
    fn one_line_names_each_kind_with_its_boundaries_and_counts_the_rest() {
        assert_eq!(of(0, 0, 0).text(), "");
        assert_eq!(of(1, 0, 0).text(), "no tool in the project: lint of b1\n");
        assert_eq!(
            of(7, 1, 2).text(),
            "no tool in the project: lint of b1, b2, b3, b4, b5 and 2 more; format of b1; \
             typecheck of b1, b2\n"
        );
        let types = of(1, 1, 1).only(Kind::Typecheck);
        assert_eq!(types.text(), "no tool in the project: typecheck of b1\n");
        assert!(types.names("typecheck") && !types.names("lint") && !types.names("format"));
        let lint = of(1, 1, 1).only(Kind::Lint);
        assert_eq!(
            lint.text(),
            "no tool in the project: lint of b1; format of b1\n"
        );
    }
}
