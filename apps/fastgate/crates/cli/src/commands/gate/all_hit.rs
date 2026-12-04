//! Try to credit the locked gate selection before admitting any worker lane.

use super::{
    Lane, check_hook,
    plan::{Inputs, Mode, Selection},
    report::{Report, Row},
    supervisor::fault,
};
use crate::commands::worktree_cache::{Draw, Recipe as Hedge};
use crate::commands::{check, native_check, run};
use crate::frame::spec::{Failure, Outcome};
use crate::runview::{self, EmptyPlan};
use clap::ArgMatches;
use fastgate_home::{Home, ProjectId};
use fastgate_queue::{Lease, launch::Interrupt};
use fastgate_reuse::BatchTiming;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::time::{Duration, Instant};

#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(in crate::commands) struct Samples {
    pub(in crate::commands) named: BTreeSet<String>,
    pub(in crate::commands) test_tree: Vec<([u8; 32], Draw)>,
    pub(in crate::commands) native_tree: BTreeMap<String, Draw>,
    pub(in crate::commands) native_shared_clippy: BTreeSet<String>,
}

impl Samples {
    pub(super) fn is_empty(&self) -> bool {
        self.named.is_empty()
            && !self.test_tree.iter().any(|(_, draw)| draw.selected)
            && !self.native_tree.values().any(|draw| draw.selected)
    }

    pub(super) fn encode_for(&self, lane: Lane) -> serde_json::Result<String> {
        #[derive(Serialize)]
        struct Assigned<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            named: Option<&'a BTreeSet<String>>,
            #[serde(skip_serializing_if = "Option::is_none")]
            test_tree: Option<&'a [([u8; 32], Draw)]>,
            #[serde(skip_serializing_if = "Option::is_none")]
            native_tree: Option<&'a BTreeMap<String, Draw>>,
            #[serde(skip_serializing_if = "Option::is_none")]
            native_shared_clippy: Option<&'a BTreeSet<String>>,
        }
        serde_json::to_string(&Assigned {
            named: (lane == Lane::Suite).then_some(&self.named),
            test_tree: (lane == Lane::Suite).then_some(self.test_tree.as_slice()),
            native_tree: (lane == Lane::Edit).then_some(&self.native_tree),
            native_shared_clippy: (lane == Lane::Edit && !self.native_shared_clippy.is_empty())
                .then_some(&self.native_shared_clippy),
        })
    }
}

#[derive(Clone, Copy, Default, Serialize)]
pub(super) struct Phases {
    pub(super) start_and_lock_ms: u64,
    pub(super) git_selection_ms: u64,
    seal_and_candidates_ms: u64,
    pass_a_ms: u64,
    pass_b_ms: u64,
    marks_ms: u64,
    lookups_ms: u64,
    coverage_ms: u64,
    built_in_check_ms: u64,
    hook_grant_ms: Option<u64>,
    hook_body_ms: Option<u64>,
    pub(super) report_ms: u64,
}

pub(super) fn millis(elapsed: Duration) -> u64 {
    elapsed.as_millis().try_into().unwrap_or(u64::MAX)
}

impl Phases {
    fn native(&mut self, timing: BatchTiming, coverage: Duration, test: Duration) {
        self.seal_and_candidates_ms = millis(timing.seal_and_candidates);
        self.pass_a_ms = millis(timing.pass_a);
        self.pass_b_ms = millis(timing.pass_b);
        self.marks_ms = millis(timing.marks);
        self.lookups_ms = millis(timing.lookups + test);
        self.coverage_ms = millis(coverage);
    }
}

pub(super) struct Probe<'a, 'm> {
    pub(super) args: &'a ArgMatches,
    pub(super) mode: &'a Mode<'m>,
    pub(super) selection: &'a Selection,
    pub(super) home: &'a Home,
    pub(super) project: &'a ProjectId,
    pub(super) interrupt: &'a Interrupt,
}

pub(super) struct Credit {
    outcomes: [Outcome; 3],
    elapsed: [Duration; 3],
    pub(super) binding: String,
    speculative_origins: Vec<String>,
    cross_checkout_credits: usize,
}

impl Probe<'_, '_> {
    pub(super) fn lookup(&self, phases: &mut Phases) -> Option<(Credit, Samples)> {
        let Selection { inputs, tests } = self.selection;
        let tests = tests.as_ref().ok()?;
        let (ambient, threads) = lane_environment();
        let selection = Instant::now();
        let [lint, typecheck] = inputs.native_pair().ok()?;
        let binding = inputs.binding(Some(tests)).ok()?;
        phases.git_selection_ms += millis(selection.elapsed());
        let (test, test_time) = self.tests(tests, &ambient)?;
        if self.interrupt.requested() {
            return None;
        }
        let native_start = Instant::now();
        let native = native_check::credited_batch(
            self.mode.reference().unwrap_or("all"),
            &inputs.loaded,
            [&lint, &typecheck],
            self.home,
            self.project,
            (&ambient, threads),
        )?;
        let native_time = native_start.elapsed();
        phases.native(native.timing, native.coverage, test_time);
        let selection = Instant::now();
        let current = Inputs::load(self.args, self.mode).ok()?;
        let picked = current.tests(self.mode, false).ok()?;
        if current.loaded.project != inputs.loaded.project
            || current.loaded.consulted_files != inputs.loaded.consulted_files
            || current.native_pair().ok()? != [lint, typecheck]
            || current.binding(Some(&picked)).ok()? != binding
        {
            return None;
        }
        phases.git_selection_ms += millis(selection.elapsed());
        let [lint_row, typecheck_row] = native.outcomes;
        let samples = draw_samples(
            &native.recipes,
            &native.shared_clippy,
            tests,
            &test.tree_recipes,
        )?;
        let test_cross_checkout = test
            .tree_recipes
            .values()
            .flatten()
            .filter(|recipe| recipe.cross_key.is_some())
            .count();
        Some((
            Credit {
                outcomes: [lint_row, typecheck_row, test.outcome],
                elapsed: [native_time, native_time, test_time],
                binding,
                speculative_origins: native
                    .speculative_origins
                    .into_iter()
                    .chain(test.speculative_origins)
                    .collect(),
                cross_checkout_credits: native.cross_checkout_credits + test_cross_checkout,
            },
            samples,
        ))
    }

    fn tests(
        &self,
        picked: &runview::Picked,
        ambient: &BTreeMap<OsString, OsString>,
    ) -> Option<(run::TestCredit, Duration)> {
        let at = Instant::now();
        let loaded = &self.selection.inputs.loaded;
        let outcome = match runview::nothing_to_run(picked) {
            Some(EmptyPlan::IgnoredChanges | EmptyPlan::NothingChanged) => {
                run::TestCredit::ordinary(Outcome::new().field("outcome", "no-work"))
            }
            Some(EmptyPlan::NoTargets) => return None,
            None => {
                if !matches!(
                    fastgate_run::guard::Guard::from_env().ok()?,
                    fastgate_run::guard::Guard::Required
                ) {
                    return None;
                }
                run::gate_test_hits(
                    loaded,
                    picked,
                    self.home,
                    self.project,
                    ambient.clone().into_iter().collect(),
                )
                .ok()?
            }
        };
        Some((outcome, at.elapsed()))
    }

    pub(super) fn finish(
        &self,
        credit: Credit,
        report: &mut Report,
        mut phases: Phases,
        admit_hook: impl FnOnce(&Interrupt) -> Result<Option<Lease>, Failure>,
    ) {
        let inputs = &self.selection.inputs;
        if !self.interrupt.requested() {
            for origin in &credit.speculative_origins {
                fastgate_status::insights::speculation::notify_hit(self.home, self.project, origin);
            }
            fastgate_status::insights::speculation::notify_cross_checkout(
                self.home,
                self.project,
                credit.cross_checkout_credits,
            );
        }
        for (i, ((name, outcome), elapsed)) in ["lint", "typecheck", "run"]
            .into_iter()
            .zip(credit.outcomes)
            .zip(credit.elapsed)
            .enumerate()
        {
            report.rungs[i] = Row::outcome(name, Ok(outcome), elapsed);
        }
        let at = Instant::now();
        let builtin = check::gate(&inputs.loaded, inputs.tracked());
        phases.built_in_check_ms = millis(at.elapsed());
        let checked = self.hook(builtin, &credit.binding, report, &mut phases, admit_hook);
        report.rungs[3] = Row::outcome("check", checked, at.elapsed());
        report.phases = Some(phases);
        if self.interrupt.requested() {
            report.interrupt_worker();
        }
    }

    fn hook(
        &self,
        builtin: Outcome,
        binding: &str,
        report: &mut Report,
        phases: &mut Phases,
        admit: impl FnOnce(&Interrupt) -> Result<Option<Lease>, Failure>,
    ) -> Result<Outcome, Failure> {
        let inputs = &self.selection.inputs;
        if builtin.exit_code(true) != 0
            || inputs.loaded.project.gate_check.is_none()
            || self.interrupt.requested()
        {
            return Ok(builtin);
        }
        let at = Instant::now();
        let lease = admit(self.interrupt)?;
        phases.hook_grant_ms = Some(millis(at.elapsed()));
        let Some(mut lease) = lease else {
            return Ok(builtin);
        };
        report.lease = Some(lease.run().to_string());
        if self.interrupt.requested() {
            return Ok(builtin);
        }
        let at = Instant::now();
        let current = Inputs::load(self.args, self.mode)?;
        let picked = current.tests(self.mode, false)?;
        let current_binding = current.binding(Some(&picked))?;
        phases.git_selection_ms += millis(at.elapsed());
        if current_binding != binding {
            return Err(fault(
                "the gate plan changed while waiting for its check hook grant",
            ));
        }
        if self.interrupt.requested() {
            return Ok(builtin);
        }
        let outcome = check_hook::payload::run(
            builtin,
            &current.loaded,
            &mut lease,
            self.mode,
            current.base(),
            self.interrupt,
        )?;
        phases.hook_body_ms = outcome.parts().1["hook_body_ms"].as_u64();
        Ok(outcome)
    }
}

fn draw_samples(
    native: &BTreeMap<String, Hedge>,
    shared_clippy: &BTreeMap<String, String>,
    tests: &runview::Picked,
    test_tree: &BTreeMap<String, Vec<Hedge>>,
) -> Option<Samples> {
    let rate = run::ordinary_cache::sample_rate().ok()?;
    let mut sampled = Samples::default();
    for (name, recipe) in native {
        if !shared_clippy.contains_key(name) {
            sampled
                .native_tree
                .insert(name.clone(), recipe.draw(rate).ok()?);
        }
    }
    for (alias, source) in shared_clippy {
        let draw = *sampled.native_tree.get(source)?;
        sampled.native_tree.insert(alias.clone(), draw);
        sampled.native_shared_clippy.insert(alias.clone());
    }
    for name in &tests.targets {
        if let Some(keys) = test_tree.get(name) {
            for recipe in keys {
                sampled
                    .test_tree
                    .push((recipe.weak.0, recipe.draw(rate).ok()?));
            }
        } else if rate.for_declared().sample().ok()? {
            sampled.named.insert(name.clone());
        }
    }
    Some(sampled)
}

/// Build the recipe's view of the queue-owned variables. Their values are projected in the
/// same way the worker projects its real grant values. No command runs with these placeholders.
fn lane_environment() -> (BTreeMap<OsString, OsString>, usize) {
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    let mut ambient: BTreeMap<_, _> = std::env::vars_os().collect();
    ambient.insert(
        "XDG_RUNTIME_DIR".into(),
        fastgate_queue::scope::payload_runtime(),
    );
    for key in fastgate_queue::LEASE_ENV_NAMES
        .into_iter()
        .filter(|name| *name != fastgate_queue::SLOTS_ENV)
    {
        ambient.insert(key.into(), threads.to_string().into());
    }
    ambient.insert("FG_TEMP_CONTROL".into(), "/run/fastgate/run-recipe".into());
    ambient.insert("TMPDIR".into(), "/run/fastgate/run-recipe/data".into());
    (ambient, threads)
}
