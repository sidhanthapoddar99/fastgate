//! `[gate] without` and `[gate.without-paths]`: the rungs and the paths a project leaves
//! unchecked on purpose, checked against its units.

use crate::config::de::Sourced;
use crate::config::keys::gate::{GateRung, WithoutPathsSection};
use crate::select::matcher::PatternSet;
use crate::select::{Model, Pattern};
use fastgate_diag::{Diagnostic, codes};

/// The rungs `[gate] without` names, each once. A listed rung that has a unit is a fault, because
/// the gate would then run a unit the project says it does not have.
pub(super) fn without(
    listed: &[Sourced<GateRung>],
    model: &Model,
    faults: &mut Vec<Diagnostic>,
) -> Vec<GateRung> {
    let mut rungs = Vec::new();
    for entry in listed {
        let rung = entry.value;
        let unit = model
            .targets
            .iter()
            .find(|(_, target)| rung.units().contains(&target.rung));
        if let Some((name, _)) = unit {
            faults.push(entry.diagnostic(
                &codes::config::BAD_VALUE,
                format!(
                    "`gate.without` names {}, but the target `{name}` is a {} unit; remove one of the two",
                    rung.name(),
                    rung.name()
                ),
            ));
        }
        if !rungs.contains(&rung) {
            rungs.push(rung);
        }
    }
    rungs.sort();
    rungs
}

/// `[gate.without-paths]` compiled: per rung, the globs whose changed sources need no pass there.
#[derive(Debug, Clone, Default)]
pub struct WithoutPaths {
    lint: Option<PatternSet>,
    typecheck: Option<PatternSet>,
}

impl PartialEq for WithoutPaths {
    fn eq(&self, other: &Self) -> bool {
        GateRung::ALL
            .into_iter()
            .all(|rung| self.patterns(rung) == other.patterns(rung))
    }
}

impl WithoutPaths {
    fn set(&self, rung: GateRung) -> Option<&PatternSet> {
        match rung {
            GateRung::Lint => self.lint.as_ref(),
            GateRung::Typecheck => self.typecheck.as_ref(),
        }
    }

    /// The globs for `rung`, in written order.
    pub fn patterns(&self, rung: GateRung) -> &[Pattern] {
        self.set(rung).map_or(&[], PatternSet::patterns)
    }

    /// The first glob for `rung` that matches `path`, the rule that waives it.
    pub fn waives(&self, rung: GateRung, path: &str) -> Option<&Pattern> {
        self.set(rung)?.first_match(path)
    }

    /// The index of every glob for `rung` that matches `path`, in written order.
    pub fn matching(&self, rung: GateRung, path: &str) -> Vec<usize> {
        self.set(rung)
            .map_or_else(Vec::new, |set| set.matching(path))
    }

    pub fn is_empty(&self) -> bool {
        GateRung::ALL
            .into_iter()
            .all(|rung| self.patterns(rung).is_empty())
    }
}

/// Compiles each rung's globs with the selection glob rules, after [`waiver_fault`] has checked
/// that each one names folders or files under one literal folder. A rung that `[gate] without`
/// already leaves out takes no paths, because the two would say the same thing twice.
pub(super) fn without_paths(
    section: &WithoutPathsSection,
    without: &[GateRung],
    faults: &mut Vec<Diagnostic>,
) -> WithoutPaths {
    let mut compiled = WithoutPaths::default();
    for rung in GateRung::ALL {
        let globs = section.of(rung);
        let Some(first) = globs.first() else {
            continue;
        };
        if without.contains(&rung) {
            faults.push(first.diagnostic(
                &codes::config::BAD_VALUE,
                format!(
                    "`gate.without-paths.{0}` waives paths on the {0} rung, which `gate.without` \
                     already leaves out; remove one of the two",
                    rung.name()
                ),
            ));
            continue;
        }
        let refused: Vec<Diagnostic> = globs
            .iter()
            .filter_map(|glob| {
                let why = waiver_fault(&glob.value, rung)?;
                Some(glob.diagnostic(&codes::config::BAD_VALUE, why))
            })
            .collect();
        let ok = refused.is_empty();
        faults.extend(refused);
        let set = ok
            .then(|| {
                let patterns = super::rules::patterns(globs, faults);
                let what = format!("`gate.without-paths.{}`", rung.name());
                PatternSet::new(&patterns, &what, faults)
            })
            .flatten();
        match rung {
            GateRung::Lint => compiled.lint = set,
            GateRung::Typecheck => compiled.typecheck = set,
        }
    }
    compiled
}

/// Why a waiver glob cannot stand, if it cannot. A waiver leaves named folders or files
/// unchecked, so every brace alternative starts with a literal folder or file name, a component
/// with no glob character, and `/` is its only separator. A glob that can match in every folder,
/// such as `**/*.rs`, waives a whole language, and a whole rung is what `[gate] without` says.
fn waiver_fault(glob: &str, rung: GateRung) -> Option<String> {
    if glob.is_empty() {
        return Some("the glob is empty; name the folders or files to leave unchecked".into());
    }
    if glob.starts_with('!') {
        return Some(format!(
            "`{glob}` reads as a negation, which `gate.without-paths` does not take; list only \
             the paths to leave unchecked"
        ));
    }
    if glob.contains('\\') {
        return Some(format!(
            "`{glob}` separates folders with `\\`; write `/`, the only separator a waiver takes"
        ));
    }
    // A class can hide a brace or a separator, as `{api/[}],*}` hides `*`, so the brace reading
    // below could see a different glob from the compiler's. A waiver names paths and needs none.
    if glob.contains(['[', ']']) {
        return Some(format!(
            "`{glob}` holds a character class `[...]`; a waiver names folders and files, so \
             write each name out, or list them as `{{a,b}}`"
        ));
    }
    let Some(alternatives) = alternatives(glob) else {
        return Some(format!(
            "`{glob}` has more than {MAX_ALTERNATIVES} brace alternatives"
        ));
    };
    alternatives.iter().find_map(|one| {
        let first = one.split('/').next().unwrap_or_default();
        Some(if one.split('/').any(|part| part == "..") {
            format!("`{glob}` holds a `..` component; a waiver names paths inside the project")
        } else if one.starts_with('/') {
            format!("`{glob}` is absolute; a waiver is relative to the project root")
        } else if is_drive(first) {
            format!("`{glob}` names a drive; a waiver is relative to the project root")
        } else if first.is_empty() || first == "." || first.contains(GLOB_CHARACTERS) {
            format!(
                "`{glob}` does not start with a folder name, so it can waive files in every \
                 folder; start it with the folder it leaves unchecked, such as `apps/x/tests/**`. \
                 To leave the whole {} rung out, name it in `gate.without`",
                rung.name()
            )
        } else {
            return None;
        })
    })
}

/// Whether a first component starts with a Windows drive, as `C:` and the drive-relative `C:foo`
/// do.
fn is_drive(first: &str) -> bool {
    let mut chars = first.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.next() == Some(':')
}

/// The characters that make a path component a pattern rather than a name. A class is refused
/// before this is read.
const GLOB_CHARACTERS: &[char] = &['*', '?', '{', '}'];

/// Past this many brace alternatives a waiver is refused, because a list that long is a mistake
/// and expanding it costs more than it is worth.
const MAX_ALTERNATIVES: usize = 256;

/// Every string a glob's braces stand for, nested braces included, or `None` past
/// [`MAX_ALTERNATIVES`]. A `{` with no matching `}` stays literal, as the glob compiler then
/// refuses it.
fn alternatives(glob: &str) -> Option<Vec<String>> {
    let mut done = Vec::new();
    let mut todo = vec![glob.to_owned()];
    while let Some(one) = todo.pop() {
        let Some((open, close, parts)) = outer_braces(&one) else {
            done.push(one);
            continue;
        };
        // Every string still to expand yields at least one alternative, so the count is known
        // before any copy is made.
        if done.len() + todo.len() + parts.len() > MAX_ALTERNATIVES {
            return None;
        }
        for part in parts {
            todo.push(format!("{}{part}{}", &one[..open], &one[close + 1..]));
        }
    }
    Some(done)
}

/// The first balanced brace group: where it opens and closes, and its top-level alternatives.
fn outer_braces(glob: &str) -> Option<(usize, usize, Vec<&str>)> {
    let open = glob.find('{')?;
    let (mut depth, mut start, mut parts) = (0usize, open + 1, Vec::new());
    for (at, c) in glob.char_indices().skip_while(|(at, _)| *at < open) {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    parts.push(&glob[start..at]);
                    return Some((open, at, parts));
                }
            }
            ',' if depth == 1 => {
                parts.push(&glob[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    None
}
