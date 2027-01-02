//! Explain a miss from the same graph snapshots that the run already compares.
//! An ambiguous or absent baseline leaves the group name alone.

use super::keeper::Keeper;
use super::numbers::{Kind, Says};
use super::row::Row;
use super::work::new_name;
use crate::declared::RunInputs;
use crate::files::ignored::visible_ignored;
use crate::input::InputKind;
use crate::ordinary::changes::{Changes, Files, Tool};
use fastgate_base::{hex, path::slashes, secret::MASK};
use fastgate_graph::{Name, Outcome, Print, RunGraph, Snapshot};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, Deserialize, Serialize)]
pub(super) struct Program {
    path: String,
    location: String,
    stamp: String,
}

pub(super) type Tools = Vec<Program>;

pub(super) type Compare = (Arc<RunInputs>, Arc<BTreeMap<String, String>>);

impl Row {
    /// Only judged work gets tool evidence. A hit never updates the record.
    #[must_use]
    pub fn explaining(
        mut self,
        inputs: Arc<RunInputs>,
        previous: Option<&Arc<BTreeMap<String, String>>>,
        sensitive: &dyn Fn(&str) -> bool,
    ) -> Self {
        self.tools = programs(&inputs, sensitive);
        if let Some(over) = &mut self.over
            && let Some(parts) = previous
        {
            over.compare = Some((inputs, Arc::clone(parts)));
        }
        self
    }
}

/// Bound the detail as for ignored examples. Outside the project show only
/// the executable and its containing folder, even in the private graph.
fn programs(inputs: &RunInputs, sensitive: &dyn Fn(&str) -> bool) -> Tools {
    // NativeContent stamps the declared program and interpreter. Executable
    // also includes every optional command on the machine. Their intersection
    // excludes both unrelated commands and config files.
    let stamps = inputs.stamps();
    let program = |stamp: &crate::input::InputStamp| {
        let (path, kind) = stamp.key();
        if kind != InputKind::NativeContent
            || stamps
                .binary_search_by(|it| it.key().cmp(&(path, InputKind::Executable)))
                .is_err()
        {
            return None;
        }
        let raw = slashes(path)?;
        if fastgate_base::forbidden(path) || sensitive(&raw) {
            return None;
        }
        let shown = if path.is_absolute() {
            let parent = path.parent()?.file_name()?.to_str()?;
            format!("…/{parent}/{}", path.file_name()?.to_str()?)
        } else {
            raw.clone()
        };
        let location = new_name(Kind::File, raw.as_bytes()).print;
        let stamp = hex::encode(*stamp.digest());
        safe(&shown, sensitive).then(|| Program {
            path: shown,
            location: format!("{location:?}"),
            stamp,
        })
    };
    let mut tools: Tools = stamps.iter().filter_map(program).take(9).collect();
    if tools.len() > 8 {
        tools.clear();
    }
    tools
}

fn safe(name: &str, sensitive: &dyn Fn(&str) -> bool) -> bool {
    name.len() <= 512
        && !name.contains(char::is_control)
        && !name.contains(MASK)
        && visible_ignored(name, sensitive)
}

fn tool_change(was: &Tools, now: &Tools) -> Option<Tool> {
    let changed = |tool: &Program| {
        let name = Path::new(&tool.path).file_name()?.to_str()?;
        let matches = |other: &&Program| Path::new(&other.path).ends_with(name);
        let mut candidates = was.iter().filter(matches);
        let old = candidates.next()?;
        if candidates.next().is_some() || now.iter().filter(matches).count() != 1 {
            return None;
        }
        let moved = old.location != tool.location;
        (moved || old.stamp != tool.stamp).then(|| Tool {
            name: name.to_owned(),
            before: old.path.clone(),
            after: tool.path.clone(),
            moved,
        })
    };
    now.iter().find_map(changed)
}

/// Resolved once per pair of lists, irrespective of the number of targets.
type Paths = HashMap<(Snapshot, Snapshot), Option<Vec<(String, bool)>>>;

impl Keeper {
    pub(super) fn changes(&mut self, rows: &[Row], outcomes: &[Outcome]) -> Vec<Changes> {
        let mut paths = Paths::default();
        rows.iter()
            .zip(outcomes)
            .map(|(row, now)| self.change(row, now, &mut paths).unwrap_or_default())
            .collect()
    }

    fn change(&mut self, row: &Row, now: &Outcome, paths: &mut Paths) -> Option<Changes> {
        let over = row.over.as_ref()?;
        let (inputs, expected) = over.compare.as_ref()?;
        let tree = self.graph.worktree(over.checkout).ok()??;
        let target = row.work.scope.owner().print;
        let id = self.graph.numbers(&[target]).ok()?.pop()??;
        let (_, work) = tree.used.iter().find(|(name, _)| *name == id)?;
        let prior = self.graph.find(&[*work]).ok()?.pop()??.last?.outcome;
        let parts: BTreeMap<String, String> = self.said(&prior, Says::Key).ok()??;
        let differs = |part: &str| {
            parts.contains_key(part)
                && expected.get(part) == parts.get(part)
                && parts.get(part) != row.parts.get(part)
        };
        let mut result = Changes::default();
        if differs("tools")
            && let Ok(Some(old)) = self.said::<Tools>(&prior, Says::Tools)
            && let Some(tool) = tool_change(&old, &row.tools)
            && safe(&tool.before, &|text| (self.masks)(text).is_some())
        {
            result.changed_tool = Some(tool);
        }
        if differs("files")
            && let Some(pair) = prior.snapshot.zip(now.snapshot)
        {
            let listed = paths.entry(pair).or_insert_with(|| self.paths(pair));
            result.changed_files = listed.as_ref().and_then(|list| counted(list, inputs));
        }
        Some(result)
    }

    fn paths(&mut self, pair: (Snapshot, Snapshot)) -> Option<Vec<(String, bool)>> {
        let changes = self.lists.moves.get(&pair)?;
        let mut paths = Vec::new();
        for &(name, added) in changes {
            let (kind, bytes) = self.graph.text(name).ok()?;
            let path = String::from_utf8(bytes).ok()?;
            if kind != Kind::File as u8 || !safe(&path, &|text| (self.masks)(text).is_some()) {
                return None;
            }
            paths.push((path, added));
        }
        paths.sort_unstable();
        Some(paths)
    }
}

fn counted(list: &[(String, bool)], inputs: &RunInputs) -> Option<Files> {
    let mut files = list
        .iter()
        .filter(|(file, added)| inputs.whole().counts_change(Path::new(file), *added));
    let first = files.next()?.0.clone();
    Some(Files {
        first,
        count: 1 + files.count(),
    })
}

/// No deletion exposes a former path. A large replacement keeps only the group reason.
pub(super) fn additions(
    old: &HashMap<Name, Print>,
    moved: &[(Name, Print)],
) -> Option<Vec<(Name, bool)>> {
    if moved.len() > 512 || moved.iter().any(|(_, value)| *value == Print::ABSENT) {
        return None;
    }
    Some(
        moved
            .iter()
            .map(|(name, _)| (*name, !old.contains_key(name)))
            .collect(),
    )
}
