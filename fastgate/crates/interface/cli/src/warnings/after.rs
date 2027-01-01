//! The warnings at the end of a run or a gate: those that it gave, and those of an earlier run that
//! still hold. Both are worked out from what the command has in hand and one read of the project's
//! entries in the store, whose number does not grow with the history.

use super::{entries_of, open};
use crate::runview::costs::Origin;
use fastgate_analytics::commands::{Command, ShownBy};
use fastgate_analytics::insights::track::{
    self, Held, Refresh, Source, Told, Tracked, WARNING, Warned,
};
use fastgate_base::time::now_ms;
use fastgate_diag::{Cost, Diagnostic, Severity, codes::run};
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::{IGNORED, IgnoreList};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long the end of a command waits for a store that another program writes.
const STORE_WAIT: Duration = Duration::from_millis(50);
/// A warning of a check that no run started for so long is not repeated.
const REPEATED_MS: u64 = 7 * 24 * 60 * 60 * 1_000;

/// Whose warnings they are.
#[derive(Debug, Clone)]
pub(crate) struct Place {
    /// `None` when the command ended before it knew its project.
    store: Option<(Home, ProjectId)>,
    root: PathBuf,
}

impl Place {
    pub(crate) fn of(origin: &Origin) -> Self {
        Self {
            store: Some((origin.home.clone(), origin.project.clone())),
            root: origin.root.clone(),
        }
    }

    /// The checkout at `root`, whose project nobody knows yet.
    pub(crate) fn at(root: &Path) -> Self {
        Self {
            store: None,
            root: root.to_owned(),
        }
    }

    /// The project's entries. A store that cannot be read now has none, and the command's own
    /// warnings still show.
    fn stored(&self) -> Vec<Tracked> {
        let Some((home, project)) = &self.store else {
            return Vec::new();
        };
        let reader = fastgate_analytics::timings::open_reader_within(home.root(), STORE_WAIT);
        let reader = reader.ok().flatten();
        let read = |reader| track::read(&reader, project.as_str()).ok();
        reader.and_then(read).unwrap_or_default()
    }
}

/// Writes the open warnings into the command's document and says how many are ignored. Gives what the
/// store has to learn of them. `command` is what the command cost, when it had something to do.
pub(crate) fn after(doc: &mut Value, place: Option<&Place>, command: Option<&Command>) -> Warned {
    let span = fastgate_base::trace::span(STAGE);
    let warned = show(doc, place, command);
    drop(span);
    time(doc);
    warned
}

/// The stage of this work in the document of a run.
const STAGE: &str = "warnings";

/// Adds the time of this work to the stages of a run, which it took before.
fn time(doc: &mut Value) {
    if let Some(stages) = doc.get_mut("stages").and_then(Value::as_array_mut) {
        let all = fastgate_base::trace::snapshot().stages.into_iter();
        stages.extend(all.filter(|one| one.name == STAGE).map(|one| json!(one)));
    }
}

fn show(doc: &mut Value, place: Option<&Place>, command: Option<&Command>) -> Warned {
    let mut stored = place.map(Place::stored).unwrap_or_default();
    let mut warned = Warned {
        held: given(doc),
        ran: command.map(started).unwrap_or_default(),
        ended: command.map(disproved).unwrap_or_default(),
    };
    let refresh = command.map_or_else(now, Refresh::of);
    let list = match place.filter(|_| !(warned.held.is_empty() && stored.is_empty())) {
        Some(place) => IgnoreList::read(&place.root).unwrap_or_else(|fault| {
            warned.held.push(unreadable(doc, *fault));
            IgnoreList::default()
        }),
        None => IgnoreList::default(),
    };
    track::after_run(&mut stored, &warned, &refresh);
    stored.retain(|entry| holds(entry, refresh.at_ms));
    let all = entries_of(stored, &list);
    let ignored: BTreeSet<&str> = all
        .iter()
        .filter(|one| super::is_ignored(one))
        .map(|one| one.key.as_str())
        .collect();
    each(doc, &mut |diagnostic| {
        if held(diagnostic).is_some_and(|one| ignored.contains(one.key.as_str())) {
            diagnostic["ignored"] = json!(true);
        }
    });
    doc["warnings"] = json!(open(&all));
    doc["warnings_ignored"] = json!(ignored.len());
    warned
}

/// The checks that the command started, so each gave every warning that it has now.
fn started(command: &Command) -> BTreeSet<String> {
    let ran = command.targets.iter().filter(|one| !one.wall.is_zero());
    ran.map(|one| one.target.clone()).collect()
}

/// The findings that the command itself disproves.
fn disproved(command: &Command) -> BTreeSet<String> {
    let codes = [run::RAM_BUDGET_UNUSED.id, run::RAM_BUDGET_UNSET.id];
    let keys = codes.map(|code| track::key_of(code, track::FINDING, "", None));
    match fastgate_analyze::used_ram(command) {
        true => keys.into(),
        false => BTreeSet::new(),
    }
}

/// A look by a command that had nothing to do, so the store learns nothing of it.
fn now() -> Refresh {
    Refresh {
        at_ms: now_ms(),
        by: ShownBy {
            command: String::new(),
            fastgate: crate::version::shown().to_owned(),
            short_id: None,
        },
        runs: 1,
    }
}

/// Whether `entry` still says something after the command.
fn holds(entry: &Tracked, now: u64) -> bool {
    let recent = || {
        entry
            .last_seen_ms
            .is_some_and(|seen| now.saturating_sub(seen) <= REPEATED_MS)
    };
    match track::source(&entry.key) {
        Some(Source::Code) => true,
        Some(Source::Run | Source::Finding) => entry.missing == 0 && recent(),
        Some(Source::Insight) | None => false,
    }
}

/// Puts a list that cannot be read among the document's diagnostics, because every warning shows
/// until it is right again.
fn unreadable(doc: &mut Value, fault: Diagnostic) -> Held {
    let warning = Diagnostic {
        severity: Severity::Warning,
        ..fault.about(IGNORED)
    };
    let warning = json!(crate::frame::render::json(&warning));
    let held = held(&warning).expect("it is a warning");
    if let Some(all) = doc["diagnostics"].as_array_mut() {
        all.push(warning);
    }
    held
}

/// Every warning of the command, each once.
fn given(doc: &mut Value) -> Vec<Held> {
    let mut all = BTreeMap::<String, (Told, u64)>::new();
    each(doc, &mut |diagnostic| {
        let Some(Held {
            key,
            told: Some(told),
        }) = held(diagnostic)
        else {
            return;
        };
        let waited = diagnostic["waited_ms"].as_u64().unwrap_or(0);
        match all.get_mut(&key) {
            Some((known, longest)) => {
                join(known, told);
                *longest = waited.max(*longest);
            }
            None => drop(all.insert(key, (told, waited))),
        }
    });
    let held = all.into_iter().map(|(key, (mut told, waited))| {
        if waited > 0 {
            let time = fastgate_base::format::duration(waited);
            told.cause
                .push_str(&format!(" The run waited {time} for it in all."));
        }
        let told = Some(told);
        Held { key, told }
    });
    held.collect()
}

/// Two processes of a run can say one thing with two causes, or the later one with a larger cost.
fn join(known: &mut Told, other: Told) {
    if !known.cause.contains(&other.cause) {
        known.cause = match other.cause.contains(&known.cause) {
            true => other.cause,
            false => format!("{} {}", known.cause, other.cause),
        };
    }
    let larger = match (known.cost, other.cost) {
        (Some(was), Some(now)) => was.parts().1 == now.parts().1 && now.parts().0 > was.parts().0,
        (None, Some(_)) => true,
        (_, None) => false,
    };
    if larger {
        known.cost = other.cost;
    }
}

/// Calls `of` with each diagnostic of the command and of the steps of a gate.
fn each(doc: &mut Value, of: &mut dyn FnMut(&mut Value)) {
    let mut lists = |part: &mut Value| {
        let list = part.get_mut("diagnostics").and_then(Value::as_array_mut);
        list.into_iter().flatten().for_each(&mut *of);
    };
    lists(doc);
    let rungs = doc.get_mut("rungs").and_then(Value::as_array_mut);
    for rung in rungs.into_iter().flatten() {
        let Some(details) = rung.get_mut("details") else {
            continue;
        };
        lists(details);
        if let Some(commands) = details.get_mut("commands") {
            lists(commands);
        }
    }
}

/// Takes the warnings of `doc` out of `text`, which a block of their own tells.
pub(crate) fn untold(text: &mut String, doc: &Value) {
    for told in crate::runview::rows(doc, "diagnostics") {
        let warns = told["severity"] == "warning";
        if let Some(rendered) = told["rendered"].as_str().filter(|_| warns) {
            *text = text.replacen(rendered, "", 1);
        }
    }
}

/// A diagnostic of a document as an entry. `None` for an error.
fn held(diagnostic: &Value) -> Option<Held> {
    let text = |key: &str| diagnostic[key].as_str();
    let code = text("code").filter(|_| diagnostic["severity"] == "warning")?;
    let about = text("about").or_else(|| diagnostic["location"]["key"].as_str());
    let check = text("check");
    let subject = about.or(check).or_else(|| text("title"));
    Some(Held {
        key: track::key_of(code, WARNING, check.unwrap_or_default(), about),
        told: Some(Told {
            check: check.map(str::to_owned),
            subject: subject.unwrap_or(code).to_owned(),
            cost: Option::<Cost>::deserialize(&diagnostic["cost"])
                .ok()
                .flatten(),
            cause: text("cause")?.to_owned(),
            next: text("next").unwrap_or_default().to_owned(),
        }),
    })
}

#[cfg(test)]
mod tests;
