//! What a run tells of a target's work, of the files beside it and of its pass.

use super::*;
use crate::contract::Filter;
use crate::session::{Report, TargetReport};
use crate::verdict_cache::Filters;
use crate::verdict_cache::check::Checks;
use fastgate_cache::ordinary::{Told, VerdictNote};
use fastgate_diag::Diagnostic;
use fastgate_diag::codes::run::{TARGET_FAILED, UNJUDGED};
use fastgate_reuse::compiled::{CompiledDigest, CompiledInputs};
use fastgate_workspace::config::{Reuse, keys::target::CacheInputs};
use sha2::{Digest, Sha256};

/// What a run asks of the check `t.unit`.
#[derive(Clone, Copy)]
pub(super) enum Asks {
    All,
    Package,
    Filter,
}

/// Two checks, and a file outside the checkout that the build of `t.unit` reads.
pub(super) struct Case {
    pub(super) checkout: Checkout,
    pub(super) read: std::path::PathBuf,
    /// What the next run has to say at its end that is of no target.
    pub(super) says: Cell<Vec<Diagnostic>>,
    runs: Cell<u32>,
}

impl Case {
    pub(super) fn new() -> Self {
        let checkout = Checkout::new(["t", "u"].map(str::to_owned).to_vec(), |_| "read.txt");
        let read = checkout.dir.path().join("read-by-the-build");
        fs::write(&read, "before").unwrap();
        Self {
            checkout,
            read,
            says: Cell::default(),
            runs: Cell::new(0),
        }
    }

    /// The report of `t.unit`, green, with what its build read.
    pub(super) fn green(&self) -> TargetReport {
        let mut report = passing_report(&["t.unit"]).targets.remove(0);
        let bytes = fs::read(&self.read).unwrap();
        let read = CompiledDigest::File(Sha256::digest(bytes).into());
        report.compiled_inputs = Some(CompiledInputs {
            files: BTreeMap::from([(self.read.clone(), read)]),
            ..Default::default()
        });
        report
    }

    pub(super) fn red(&self) -> TargetReport {
        let mut report = self.green();
        report.status = TargetStatus::Failed;
        report.cases[0].status = CaseStatus::Failed;
        report
    }

    /// What a run of `t.unit` that `asks` tells, which ends as `report` says unless a pass answers it.
    /// `meanwhile` happens while it runs.
    pub(super) fn told(
        &self,
        asks: Asks,
        report: impl FnOnce() -> TargetReport,
        meanwhile: impl FnOnce(&mut Run<'_>),
    ) -> (VerdictState, Told) {
        let note = self.note(asks, report, meanwhile);
        (note.state, note.told)
    }

    /// As [`Self::told`], with all that the note says.
    pub(super) fn note(
        &self,
        asks: Asks,
        report: impl FnOnce() -> TargetReport,
        meanwhile: impl FnOnce(&mut Run<'_>),
    ) -> VerdictNote {
        self.noted((asks, None), report, meanwhile)
    }

    /// The note of a run that starts `t.unit` to check the pass that matches, as `checks` has it.
    pub(super) fn sampled(
        &self,
        checks: Checks,
        report: impl FnOnce() -> TargetReport,
    ) -> VerdictNote {
        let start = |run: &mut Run<'_>| {
            run.mark("t.unit", crate::verdict_cache::Mark::Start);
        };
        self.noted((Asks::All, Some(checks)), report, start)
    }

    fn noted(
        &self,
        (asks, checks): (Asks, Option<Checks>),
        report: impl FnOnce() -> TargetReport,
        meanwhile: impl FnOnce(&mut Run<'_>),
    ) -> VerdictNote {
        let c = &self.checkout;
        self.runs.set(self.runs.get() + 1);
        let dir = c.claim(&format!("run-{}", self.runs.get()));
        let lang = StubRust::default();
        let languages = Languages::new().with(&lang);
        let part = match asks {
            Asks::Package => narrowed(c),
            Asks::All | Asks::Filter => BTreeMap::new(),
        };
        let mut asked = scope(&c.loaded, (&c.home, &c.project), &dir, &languages);
        match asks {
            Asks::All => {}
            Asks::Package => asked.scoped = &part,
            Asks::Filter => {
                let texts = Filter::holds(vec!["ok".into()]).unwrap();
                asked.filters = Filters::of(&c.loaded, &c.names, Some(&texts));
            }
        }
        // Another run than the last, or its red end would count for this one too.
        let id = format!("run-{}", self.runs.get());
        let mut run = drawn_run(asked);
        run.part_of(&id);
        if let Some(checks) = checks {
            run.checks = checks;
        }
        let names = &c.names[..1];
        let reused = run.decide_all(&c.asked(names)).reused.remove("t.unit");
        meanwhile(&mut run);
        let mut target = report();
        target.reused = reused.map(|(pass, _)| pass);
        let report = Report {
            targets: vec![target],
            diagnostics: self.says.take(),
            ..passing_report(&["t.unit"])
        };
        run.finish(&report, Ok(())).notes.remove("t.unit").unwrap()
    }

    pub(super) fn ended(&self, asks: Asks, report: TargetReport) -> (VerdictState, Told) {
        self.told(
            asks,
            || report,
            |run| {
                if run.pending.contains_key("t.unit") {
                    run.mark("t.unit", Mark::Start);
                }
            },
        )
    }
}

#[test]
fn the_work_is_the_same_whatever_was_asked_and_whatever_ended_before() {
    let case = Case::new();
    let (_, first) = case.ended(Asks::All, case.red());
    let work = first.work.expect("a key");
    for (asks, report) in [
        (Asks::Filter, case.red()),
        (Asks::Package, case.red()),
        (Asks::Filter, case.green()),
        (Asks::Package, case.green()),
        (Asks::All, case.green()),
    ] {
        let (state, told) = case.ended(asks, report);
        assert_eq!((state, told.work), (VerdictState::Fresh, Some(work)));
    }
    let (state, told) = case.ended(Asks::All, case.green());
    assert_eq!((state, told.work), (VerdictState::Reused, Some(work)));
    case.checkout.write("read.txt", "after\n");
    let (_, edited) = case.ended(Asks::All, case.green());
    assert!(edited.work.is_some_and(|edited| edited != work));
}

#[test]
fn a_target_that_always_runs_tells_nothing_of_its_work() {
    let mut case = Case::new();
    let project = &mut case.checkout.loaded.project;
    let target = project.target.get_mut("t.unit").unwrap();
    target.value.cache_inputs = CacheInputs::Never;
    let (_, told) = case.ended(Asks::All, case.green());
    assert_eq!(told.work, None);
    assert!(told.kept.unwrap().is_err());
}

#[test]
fn a_run_that_may_look_for_no_pass_of_a_part_still_tells_its_work() {
    let mut case = Case::new();
    case.checkout.loaded.config.reuse = Reuse::Whole;
    let (_, whole) = case.ended(Asks::All, case.red());
    let (_, part) = case.ended(Asks::Filter, case.green());
    assert!(whole.work.is_some());
    assert_eq!((part.work, part.evidence), (whole.work, None));
    let why = part.kept.expect("a green end").unwrap_err();
    assert!(why.contains("no part keeps a pass"), "{why}");
}

/// Two runs of the same work rest on the same files when their numbers are the same, whether they
/// made the pass, found it or were red.
#[test]
fn a_red_run_and_the_pass_after_it_rest_on_the_same_files() {
    let case = Case::new();
    let (_, red) = case.ended(Asks::All, case.red());
    let (_, green) = case.ended(Asks::All, case.green());
    let (state, reused) = case.ended(Asks::All, case.green());
    assert_eq!(state, VerdictState::Reused);
    assert!(green.evidence.is_some());
    assert_eq!([red.evidence, reused.evidence], [green.evidence; 2]);
    fs::write(&case.read, "after").unwrap();
    let (state, other) = case.ended(Asks::All, case.green());
    assert_eq!(state, VerdictState::Fresh);
    assert_eq!(other.work, green.work, "the key does not hold that file");
    assert!(other.evidence.is_some() && other.evidence != green.evidence);
}

#[test]
fn what_nobody_can_name_is_not_known() {
    let case = Case::new();
    let unbuilt = || {
        let mut report = case.red();
        let why = Diagnostic::error(&TARGET_FAILED, "the doctests do not build");
        report.diagnostics.push(why);
        report
    };
    let (_, told) = case.ended(Asks::All, unbuilt());
    assert_eq!(told.evidence, None, "a build that failed read more");
    let no_case = || {
        let mut report = case.red();
        report.cases.clear();
        report
    };
    let (_, told) = case.ended(Asks::All, no_case());
    assert_eq!(told.evidence, None, "nothing says that it was built");
    let opened = |run: &mut Run<'_>| run.pending.get_mut("t.unit").unwrap().unread = true;
    let (_, told) = case.told(Asks::All, || case.red(), opened);
    assert_eq!(told.evidence, None, "a red run reads no opened file");
    let edit = |_: &mut Run<'_>| case.checkout.write("read.txt", "moved\n");
    for report in [case.red(), case.green()] {
        let (_, told) = case.told(Asks::All, || report, edit);
        assert_eq!(told.evidence, None, "nobody knows which files it ran on");
        case.checkout.write("read.txt", "before\n");
    }
}

#[test]
fn a_green_run_tells_what_became_of_its_pass_and_why() {
    let case = Case::new();
    let kept = |told: Told| told.kept.expect("a green end");
    let edit = |_: &mut Run<'_>| case.checkout.write("read.txt", "moved\n");
    let (_, told) = case.told(Asks::All, || case.green(), edit);
    let why = kept(told).unwrap_err();
    assert!(
        why.contains("read.txt") && !why.contains("no matching"),
        "{why}"
    );
    let refuse = |run: &mut Run<'_>| {
        run.forget("t.unit");
        run.refuse("t.unit", "it has no key");
    };
    let (_, told) = case.told(Asks::All, || case.green(), refuse);
    assert_eq!((told.work, told.evidence), (None, None));
    assert_eq!(kept(told), Err("it has no key".to_owned()));
    let flaky = || {
        let mut report = case.green();
        report.cases[0].result.retries = Some(1);
        report
    };
    let (_, told) = case.ended(Asks::All, flaky());
    assert!(told.evidence.is_some());
    let why = kept(told).unwrap_err();
    let again = "a test passed only when it was tried again, so no pass is stored";
    assert_eq!(why, again);
    let (_, told) = case.ended(Asks::All, case.green());
    assert_eq!(kept(told), Ok(()));
    let (state, told) = case.ended(Asks::All, case.green());
    assert_eq!((state, told.kept), (VerdictState::Reused, None));
    let mut stopped = case.green();
    stopped.status = TargetStatus::NotRun;
    let (_, told) = case.ended(Asks::Package, stopped);
    assert_eq!(told.kept, None);
}

/// Nothing that counts changed between the runs, so only the note of the last one knows the cause.
#[test]
fn a_run_over_the_same_inputs_says_why_the_last_one_kept_no_pass() {
    let case = Case::new();
    let start = |run: &mut Run<'_>| {
        run.mark("t.unit", Mark::Start);
    };
    let refuse = |run: &mut Run<'_>| {
        run.forget("t.unit");
        run.refuse("t.unit", "it has no key. Name its file");
    };
    case.note(Asks::All, || case.green(), refuse);
    let noted = "its last run that ended in this checkout noted";
    let code = UNJUDGED.id;
    case.says
        .set(vec![Diagnostic::error(&UNJUDGED, "a process is left")]);
    let why = case.note(Asks::All, || case.green(), start).why;
    let quoted = format!("({noted}: it has no key; name its file). the run ended with {code}");
    assert!(why.contains(&quoted), "{why}");

    let why = case.note(Asks::All, || case.green(), start).why;
    let quoted = format!(
        "the check has no pass over the same inputs, and {noted}: the run ended with {code}, so no \
         pass is stored; `fastgate explain {code}` says what to do. a verified pass was stored"
    );
    assert_eq!(why, quoted);
}

/// A unit that ends as a part and as a target of its own in one run has one look and one note.
#[test]
fn a_green_end_beside_a_red_one_of_the_same_run_says_why_it_kept_no_pass() {
    let case = Case::new();
    let part = case.red();
    let beside = |run: &mut Run<'_>| {
        run.mark("t.unit", Mark::Start);
        run.part_ended(&part);
    };
    let (_, told) = case.told(Asks::All, || case.green(), beside);
    let why = told.kept.unwrap().unwrap_err();
    assert!(why.contains("red once in this run"), "{why}");
    let part = case.green();
    let beside = |run: &mut Run<'_>| {
        run.mark("t.unit", Mark::Start);
        run.part_ended(&part);
    };
    let (_, told) = case.told(Asks::All, || case.green(), beside);
    assert_eq!(told.kept, Some(Ok(())));
}

#[test]
fn only_an_edit_during_a_failed_run_marks_its_result_as_stale() {
    for edit in [false, true] {
        let case = Case::new();
        let checkout = &case.checkout;
        let dir = checkout.claim("run");
        let lang = StubRust::default();
        let languages = Languages::new().with(&lang);
        let mut run = checkout.run(&checkout.home, &dir, &languages);
        run.decide_all(&checkout.asked(&checkout.names[..1]));
        if edit {
            checkout.write("read.txt", "after");
        }
        let report = Report {
            targets: vec![case.red()],
            ..passing_report(&["t.unit"])
        };
        let result = run.finish(&report, Ok(()));
        assert!(result.stored.is_empty());
        let stale = result.stale_shared_build;
        assert_eq!(stale.len(), usize::from(edit));
        if edit {
            assert_eq!(stale[0].1.files, ["read.txt"]);
        }
    }
}
