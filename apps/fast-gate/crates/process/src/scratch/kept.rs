//! What one sweep could not retire, told once. Every run sweeps, and a warning for each kept folder
//! repeated the same lines on every run until they buried the run's own result. A folder whose
//! processes may still run is always named on its own, in a warning of its own, first; only the
//! kinds that hold no process fast-gate can stop are counted.

use crate::process::scope::fault::{Fault, Kind};
use fast_gate_diag::Diagnostic;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;

/// How a kept run is told, the most pressing first. A run kept for more than one reason is told
/// once, by the most pressing.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Class {
    /// Its processes may still run: named on its own, in the first warning.
    Live,
    /// fast-gate could not tell: named on its own.
    Unchecked,
    /// Holds no process fast-gate can stop: counted, with the first one's name.
    Inert(Inert),
}

/// The kinds a warning counts instead of naming every folder.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Inert {
    OldShape,
    Unconfirmed,
    Unclaimed,
}

impl Inert {
    fn what(self) -> &'static str {
        match self {
            Self::OldShape => "a slice an older fast-gate named and never confirmed",
            Self::Unconfirmed => "a slice that was never created",
            Self::Unclaimed => "no fast-gate claim, so it is skipped",
        }
    }
}

/// What one sweep kept: every run, with the order the sweep met it, how it is told and why; and
/// every `.placing-` entry it could not remove, with why, in the order met.
#[derive(Default)]
pub(super) struct Kept {
    runs: BTreeMap<String, (usize, Class, String)>,
    placements: Vec<(String, String)>,
}

impl Kept {
    /// `run` stays because `record` in it, or the run folder itself when `record` is `run`, could
    /// not be retired.
    pub(super) fn not_retired(&mut self, run: &Path, record: &Path, why: &io::Error) {
        let class = match Fault::kind_of(why) {
            Kind::Running | Kind::OtherOwner => Class::Live,
            Kind::Unchecked => Class::Unchecked,
            Kind::Unconfirmed => Class::Inert(Inert::Unconfirmed),
            Kind::OldShape => Class::Inert(Inert::OldShape),
        };
        let reason = if record == run {
            why.to_string()
        } else {
            let name = file_name(record);
            if name.starts_with(super::claim::PREFIX) {
                format!("its claim: {why}")
            } else {
                format!("record `{name}`: {why}")
            }
        };
        self.add(run, class, reason);
    }

    /// `run` has no verified fast-gate claim, so the sweep leaves it alone.
    pub(super) fn unclaimed(&mut self, run: &Path) {
        let reason = Inert::Unclaimed.what().to_owned();
        self.add(run, Class::Inert(Inert::Unclaimed), reason);
    }

    /// The `.placing-` entry at `path` stays, for `why`.
    pub(super) fn placement(&mut self, path: &Path, why: String) {
        self.placements.push((file_name(path), why));
    }

    fn add(&mut self, run: &Path, class: Class, reason: String) {
        let order = self.runs.len();
        let entry = self
            .runs
            .entry(file_name(run))
            .or_insert((order, class, reason.clone()));
        if class < entry.1 {
            (entry.1, entry.2) = (class, reason);
        }
    }

    /// The sweep's warnings: first one naming every run whose processes may still run, then one
    /// for the rest, which names each run it could not check and counts each harmless kind and
    /// each reason a `.placing-` entry stayed. None when the sweep kept nothing.
    pub(super) fn report(self, root: &Path) -> Vec<Diagnostic> {
        let mut runs: Vec<_> = self.runs.into_iter().collect();
        runs.sort_by_key(|(_, (order, ..))| *order);
        [live(&runs, root), rest(&runs, &self.placements, root)]
            .into_iter()
            .flatten()
            .collect()
    }
}

/// Every kept run, in the order the sweep met it, with how it is told and why.
type Runs = [(String, (usize, Class, String))];

/// Each run of `class`, by name, with its reason.
fn named(runs: &Runs, class: Class) -> Vec<String> {
    runs.iter()
        .filter(|(_, (_, c, _))| *c == class)
        .map(|(run, (.., why))| format!("run `{run}`: {why}"))
        .collect()
}

fn live(runs: &Runs, root: &Path) -> Option<Diagnostic> {
    let live = named(runs, Class::Live);
    if live.is_empty() {
        return None;
    }
    let cause = format!(
        "scratch at {} kept {} whose processes may still run: {}",
        root.display(),
        count(live.len()),
        live.join("; ")
    );
    Some(told(&cause).note("The next sweep will retry retirement."))
}

fn rest(runs: &Runs, placements: &[(String, String)], root: &Path) -> Option<Diagnostic> {
    let unchecked = named(runs, Class::Unchecked);
    let inert = inert(runs);
    let total = unchecked.len() + inert.values().map(Vec::len).sum::<usize>();
    let mut kept = Vec::new();
    if total > 0 {
        kept.push(format!("{} it could not retire", count(total)));
    }
    if !placements.is_empty() {
        kept.push(format!("{} it could not remove", entries(placements.len())));
    }
    if kept.is_empty() {
        return None;
    }
    let mut parts = unchecked.clone();
    parts.extend(
        inert
            .iter()
            .map(|(kind, runs)| grouped(&format!("run `{}`", runs[0]), runs.len(), kind.what())),
    );
    parts.extend(
        by_reason(placements)
            .into_iter()
            .map(|(why, names)| grouped(&format!("`{}`", names[0]), names.len(), why)),
    );
    let cause = format!(
        "scratch at {} kept {}: {}",
        root.display(),
        kept.join(" and "),
        parts.join("; ")
    );
    let warning = notes(told(&cause), !unchecked.is_empty(), &inert);
    Some(match placements.is_empty() {
        true => warning,
        false => warning.note(
            "A `.placing-` entry holds no claim and no process. The sweep removes only a regular \
             file of this user, under the lock every placement holds, and touches nothing else.",
        ),
    })
}

/// The runs of each harmless kind, in the order the sweep met them.
fn inert(runs: &Runs) -> BTreeMap<Inert, Vec<&String>> {
    let mut inert: BTreeMap<Inert, Vec<&String>> = BTreeMap::new();
    for (run, (_, class, _)) in runs {
        if let Class::Inert(kind) = class {
            inert.entry(*kind).or_default().push(run);
        }
    }
    inert
}

/// `first`, then how many more share `what`.
fn grouped(first: &str, all: usize, what: &str) -> String {
    match all - 1 {
        0 => format!("{first}: {what}"),
        more => format!("{first} and {more} more: {what}"),
    }
}

/// The `.placing-` entries by reason, each reason once, in the order first met.
fn by_reason(placements: &[(String, String)]) -> Vec<(&str, Vec<&str>)> {
    let mut groups: Vec<(&str, Vec<&str>)> = Vec::new();
    for (name, why) in placements {
        match groups.iter_mut().find(|(seen, _)| seen == why) {
            Some((_, names)) => names.push(name),
            None => groups.push((why, vec![name])),
        }
    }
    groups
}

fn entries(placements: usize) -> String {
    if placements == 1 {
        "1 placement entry".to_owned()
    } else {
        format!("{placements} placement entries")
    }
}

fn count(runs: usize) -> String {
    if runs == 1 {
        "1 run".to_owned()
    } else {
        format!("{runs} runs")
    }
}

fn told(cause: &str) -> Diagnostic {
    super::warning(cause).next("fast-gate help home-folder")
}

/// What a reader of the second warning may do about each kind it holds.
fn notes(warning: Diagnostic, retried: bool, inert: &BTreeMap<Inert, Vec<&String>>) -> Diagnostic {
    let mut warning = warning;
    if retried {
        warning = warning.note("The next sweep will retry retirement.");
    }
    if inert.contains_key(&Inert::Unconfirmed) {
        warning = warning.note(
            "A slice that was never created is absent, so its record holds no process; it stays \
             until the machine restarts and needs no action.",
        );
    }
    if inert.contains_key(&Inert::OldShape) {
        warning = warning.note(
            "A slice an older fast-gate named and never confirmed is never looked up, because a \
             lost reply could still create it; its record stays until the machine restarts.",
        );
    }
    warning
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fault(kind: Kind, why: &str) -> io::Error {
        Fault::new(kind, why).into()
    }

    fn keep(kept: &mut Kept, root: &Path, run: &str, kind: Kind, why: &str) {
        let run = root.join(run);
        kept.not_retired(&run, &run.join("scope"), &fault(kind, why));
    }

    #[test]
    fn seventeen_old_runs_are_one_count_and_never_hide_a_live_or_unchecked_run() {
        let root = Path::new("/run/user/1000/fastgate/scratch");
        let mut kept = Kept::default();
        for n in 0..17 {
            let why = "scratch contains an invalid scope name";
            keep(
                &mut kept,
                root,
                &format!("tool_{n:02}"),
                Kind::OldShape,
                why,
            );
        }
        keep(
            &mut kept,
            root,
            "crashed",
            Kind::Unconfirmed,
            "absent but unconfirmed",
        );
        keep(
            &mut kept,
            root,
            "unread",
            Kind::Unchecked,
            "systemd did not answer",
        );
        let why = "runner slice r1.slice has not retired";
        keep(&mut kept, root, "stopped", Kind::Running, why);
        let warnings = kept.report(root);
        assert_eq!(warnings.len(), 2);
        assert_eq!(
            warnings[0].cause,
            "scratch at /run/user/1000/fastgate/scratch kept 1 run whose processes may still \
             run: run `stopped`: record `scope`: runner slice r1.slice has not retired"
        );
        assert_eq!(
            warnings[1].cause,
            "scratch at /run/user/1000/fastgate/scratch kept 19 runs it could not retire: run \
             `unread`: record `scope`: systemd did not answer; run `tool_00` and 16 more: a slice \
             an older fast-gate named and never confirmed; run `crashed`: a slice that was never \
             created"
        );
        assert!(warnings.iter().all(|w| !w.cause.contains("other reasons")));
        assert_eq!(warnings[1].notes.len(), 3, "{:?}", warnings[1].notes);
        assert!(warnings.iter().all(|w| w.code.id == "FG6024"));
    }

    #[test]
    fn every_run_whose_processes_may_still_run_is_named_however_many_leftovers_there_are() {
        let root = Path::new("/scratch");
        let mut kept = Kept::default();
        for n in 0..40 {
            keep(
                &mut kept,
                root,
                &format!("old{n}"),
                Kind::OldShape,
                "invalid",
            );
        }
        keep(
            &mut kept,
            root,
            "a",
            Kind::OtherOwner,
            "systemd reports another owner for a",
        );
        keep(
            &mut kept,
            root,
            "b",
            Kind::Running,
            "runner slice b has not retired",
        );
        let live = &kept.report(root)[0];
        assert!(
            live.cause
                .contains("kept 2 runs whose processes may still run")
        );
        assert!(
            live.cause
                .contains("run `a`: record `scope`: systemd reports another owner")
        );
        assert!(
            live.cause
                .contains("run `b`: record `scope`: runner slice b has not retired")
        );
    }

    #[test]
    fn an_error_with_no_kind_is_named_as_unchecked_and_a_claimless_run_is_counted() {
        let root = Path::new("/scratch");
        let mut kept = Kept::default();
        let one = root.join("one");
        kept.not_retired(&one, &root.join(".claim-one"), &io::Error::other("busy"));
        kept.unclaimed(&root.join("stray"));
        let warnings = kept.report(root);
        assert_eq!(warnings.len(), 1);
        assert_eq!(
            warnings[0].cause,
            "scratch at /scratch kept 2 runs it could not retire: run `one`: its claim: busy; run \
             `stray`: no fast-gate claim, so it is skipped"
        );
        assert_eq!(warnings[0].notes, ["The next sweep will retry retirement."]);
    }

    #[test]
    fn a_run_kept_for_two_reasons_is_told_once_by_the_more_pressing() {
        let root = Path::new("/scratch");
        let mut kept = Kept::default();
        keep(&mut kept, root, "one", Kind::OldShape, "invalid");
        let run = root.join("one");
        let group = fault(Kind::Running, "group 7 is still alive");
        kept.not_retired(&run, &run.join("group-7"), &group);
        let warnings = kept.report(root);
        assert_eq!(warnings.len(), 1);
        assert!(
            warnings[0]
                .cause
                .contains("kept 1 run whose processes may still run: run `one`")
        );
    }

    #[test]
    fn placing_entries_are_counted_by_reason_beside_the_runs() {
        let root = Path::new("/scratch");
        let mut kept = Kept::default();
        keep(&mut kept, root, "old", Kind::OldShape, "invalid");
        for name in [".placing-a", ".placing-b"] {
            kept.placement(&root.join(name), "not a file a placement writes".into());
        }
        let denied = "could not be removed: Permission denied (os error 13)";
        kept.placement(&root.join(".placing-c"), denied.into());
        let warnings = kept.report(root);
        assert_eq!(warnings.len(), 1);
        assert_eq!(
            warnings[0].cause,
            "scratch at /scratch kept 1 run it could not retire and 3 placement entries it could \
             not remove: run `old`: a slice an older fast-gate named and never confirmed; \
             `.placing-a` and 1 more: not a file a placement writes; `.placing-c`: could not be \
             removed: Permission denied (os error 13)"
        );
        assert!(
            warnings[0]
                .notes
                .iter()
                .any(|note| note.contains("`.placing-` entry holds no claim"))
        );
    }

    #[test]
    fn a_sweep_that_kept_nothing_says_nothing() {
        assert!(Kept::default().report(Path::new("/scratch")).is_empty());
    }
}
