//! One comparison per edited member and exact set of rebuilt test programs.

use fastgate_analytics::commands::Command;
use fastgate_base::format::bytes;
use fastgate_diag::codes::run::REBUILT_PROGRAMS;
use serde::Serialize;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Serialize)]
pub struct RebuildAdvice {
    pub code: &'static str,
    pub project: String,
    pub package: String,
    pub edits: usize,
    pub programs: Vec<ProgramSize>,
    pub average_bytes: u64,
    pub ceiling_bytes: u64,
    pub message: String,
    pub next: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ProgramSize {
    pub name: String,
    pub total_bytes: u64,
}

// The same clean commit counts only once, even in another checkout. An uncommitted
// edit needs its save time. A change during execution leaves no stable attribution.
type Edit<'a> = (&'a str, &'a str, Option<i64>);

fn edit(run: &Command) -> Option<Edit<'_>> {
    let commit = run.commit.as_deref()?;
    if run.edited.is_some() {
        return None;
    }
    match run.uncommitted? {
        0 => Some((commit, "", None)),
        _ if !run.worktree.is_empty() => Some(("", &run.worktree, Some(run.saved_ms?))),
        _ => None,
    }
}

#[derive(Default)]
struct Group<'a> {
    edits: BTreeSet<Edit<'a>>,
    totals: BTreeMap<&'a str, u128>,
}

/// The caller supplies the same seven days as the other Improve comparisons.
pub fn recurring_builds(runs: &[&Command]) -> Vec<RebuildAdvice> {
    let mut groups = BTreeMap::new();
    for run in runs {
        let Some(edit) = edit(run) else { continue };
        for build in run.targets.iter().flat_map(|t| &t.rebuilt) {
            let Some(package) = build.edited_package.as_deref() else {
                continue;
            };
            let names: Vec<_> = build.programs.keys().collect();
            let key = (run.project.as_str(), package, names);
            let group = groups.entry(key).or_insert_with(Group::default);
            if group.edits.insert(edit) {
                for (name, size) in &build.programs {
                    *group.totals.entry(name.as_str()).or_default() += u128::from(*size);
                }
            }
        }
    }
    let mut rows: Vec<_> = groups
        .into_iter()
        .filter_map(|((project, package, _), group)| group.advice(project, package))
        .collect();
    rows.sort_by_key(|row| Reverse(row.ceiling_bytes));
    rows
}

impl Group<'_> {
    fn advice(self, project: &str, package: &str) -> Option<RebuildAdvice> {
        let edits = self.edits.len();
        let ceiling = u64::try_from(self.totals.values().sum::<u128>()).ok()?;
        if edits < 5 || ceiling < 1_000_000_000 {
            return None;
        }
        let average = ceiling / edits as u64;
        let mut programs: Vec<_> = self
            .totals
            .into_iter()
            .map(|(name, total)| ProgramSize {
                name: name.to_owned(),
                total_bytes: total as u64,
            })
            .collect();
        programs.sort_by_key(|p| Reverse(p.total_bytes));
        let message = describe(package, edits, &programs, average, ceiling);
        Some(RebuildAdvice {
            code: REBUILT_PROGRAMS.id,
            project: project.into(),
            package: package.into(),
            edits,
            programs,
            average_bytes: average,
            ceiling_bytes: ceiling,
            message,
            next: ["fastgate", "explain", REBUILT_PROGRAMS.id]
                .map(str::to_owned)
                .to_vec(),
        })
    }
}

fn describe(
    package: &str,
    edits: usize,
    programs: &[ProgramSize],
    average: u64,
    ceiling: u64,
) -> String {
    let names = programs
        .iter()
        .map(|p| format!("{} ({})", p.name, bytes(p.total_bytes)));
    let names = names.collect::<Vec<_>>().join(", ");
    let n = programs.len();
    let noun = if n == 1 { "program" } else { "programs" };
    format!(
        "{edits} edits in {package} rebuilt the same {n} test {noun} over seven days. \
         Program sizes averaged {} per edit. At most {} of program output could be avoided. \
         These are executable sizes, not measured disk writes. Largest first by total size, \
         {names}. Cases that do not need {package} can live in a package that does not depend on it.",
        bytes(average),
        bytes(ceiling),
    )
}
