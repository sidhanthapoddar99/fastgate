//! Match warm reads to authenticated crate proofs and select inputs for new crate proofs.

use super::Before;
use super::compiler::{Calls, Epoch, read_open, spelled};
use super::dependencies::EpochInputs;
use super::units::Unit;
use fastgate_answer::{Moment, Root, Stamp};
use fastgate_lint::UnitRecord;
use fastgate_observe::{Act, CargoProgram, CargoScriptRole, Question};
use fastgate_passes::{Checkout, Store};
use fastgate_reuse::{CheckedInputs, Lookup, validate_cargo_inputs};
use fastgate_tree::{Digest, Facts, Label, Root as LabelRoot};
use fastgate_walk::{Roots, Walked};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(in super::super) struct Derived {
    pub groups: BTreeMap<(u64, u32), Vec<Digest>>,
    pub rebuilt: BTreeMap<Digest, BTreeSet<Label>>,
    pub script_environments: BTreeMap<Digest, Digest>,
    pub reused: Vec<CheckedInputs>,
    pub reused_coverage: BTreeSet<Label>,
    pub opens: BTreeSet<(u64, u32)>,
    files: BTreeMap<PathBuf, Stamp>,
    retired: Option<Moment>,
    pub inventory_units: usize,
    pub program_calls: usize,
    pub import_misses: BTreeMap<&'static str, usize>,
    pub unverified_units: BTreeMap<&'static str, usize>,
    pub ran_build_script: bool,
}

pub(in super::super) struct Check<'a> {
    pub store: &'a Store,
    pub checkout: &'a Checkout,
    pub roots: &'a Roots,
    pub facts: &'a Facts,
    pub threads: usize,
}

impl Derived {
    pub(in super::super) fn of(
        recorded: Option<&UnitRecord>,
        before: Option<&Before>,
        parent: Digest,
        check: Check<'_>,
    ) -> Self {
        let Some(recorded) = recorded else {
            return Self::default();
        };
        let Some((inventory, log)) = recorded.cargo.as_ref().zip(recorded.check.log.recorded())
        else {
            return Self::default();
        };
        if check.roots.checkout() != check.checkout.path() {
            return Self::default();
        }
        let ran_build_script = log.cargo_scripts().is_some_and(|scripts| {
            scripts
                .execs
                .iter()
                .any(|exec| exec.role == CargoScriptRole::Execute)
        });
        if !inventory.build_scripts.is_empty() {
            let mut plan = Self {
                ran_build_script,
                ..Self::default()
            };
            if let Some((scripts, before)) = log.cargo_scripts().zip(before) {
                for script in &inventory.build_scripts {
                    if let Err(reason) = super::script_outputs::retained(script, scripts, before) {
                        *plan.unverified_units.entry(reason).or_default() += 1;
                    }
                }
            }
            return plan;
        }
        let Ok(target) = Root::pin(&inventory.target_dir) else {
            return Self::default();
        };
        let calls = Calls::of(log);
        let mut plan = Self {
            inventory_units: inventory.artifacts.len(),
            program_calls: log.cargo_program_calls().len(),
            ran_build_script,
            ..Self::default()
        };
        let units: Vec<_> = inventory
            .artifacts
            .iter()
            .filter_map(|artifact| {
                match Unit::read(parent, inventory, artifact, &calls, &target, before) {
                    Ok(unit) => Some(unit),
                    Err(reason) => {
                        *plan.unverified_units.entry(reason).or_default() += 1;
                        None
                    }
                }
            })
            .collect();
        plan.retired = Moment::now().ok();
        if plan.retired.is_some() {
            plan.reuse(&units, &calls, &check);
        }
        plan.attribute(
            &units,
            &calls,
            &inventory.target_dir,
            check.roots.checkout(),
        );
        plan
    }

    fn reuse(&mut self, units: &[Unit<'_>], calls: &Calls<'_>, check: &Check<'_>) {
        let warm: Vec<_> = units
            .iter()
            .filter(|unit| unit.compiled.is_none())
            .collect();
        let queries: Vec<_> = warm
            .iter()
            .map(|unit| fastgate_reuse::Unit {
                weak: unit.weak,
                facts: check.facts,
            })
            .collect();
        let Ok(batch) = validate_cargo_inputs(
            check.store,
            check.checkout,
            check.roots,
            &queries,
            check.threads,
        ) else {
            return;
        };
        for (unit, found) in warm.into_iter().zip(batch.units) {
            let hit = match found {
                Lookup::Hit(hit) => hit,
                Lookup::Miss(why) => {
                    *self.import_misses.entry(miss_reason(&why)).or_default() += 1;
                    continue;
                }
            };
            let Some(inputs) = hit.inputs else { continue };
            if unit.files.keys().all(|path| safe_consumers(calls, path)) {
                self.reused_coverage.extend(
                    hit.coverage
                        .rows()
                        .flat_map(|(_, labels)| labels.iter().cloned()),
                );
                self.reused.push(*inputs);
                for (path, read) in &unit.files {
                    self.files.insert(path.clone(), *read.stamp());
                    self.opens.extend(
                        calls
                            .on(path)
                            .filter(|call| read_open(call, path))
                            .map(|call| (call.order, call.pid)),
                    );
                }
            }
        }
    }

    fn attribute(&mut self, units: &[Unit<'_>], calls: &Calls<'_>, target: &Path, checkout: &Path) {
        let dependencies = EpochInputs::of(calls, units, &self.files, target);
        let units: BTreeMap<_, _> = units
            .iter()
            .filter_map(|unit| Some((unit.compiled.as_ref()?.epoch, unit)))
            .collect();
        let known_epochs = units.keys().copied().collect();
        let sources = units
            .values()
            .filter_map(|unit| unit.compiled.as_ref())
            .flat_map(|compiler| compiler.inputs.iter().map(PathBuf::as_path))
            .collect();
        for (&epoch, unit) in &units {
            let Some(all) = dependencies.closure(epoch, &units) else {
                continue;
            };
            let compiled = unit
                .compiled
                .as_ref()
                .expect("the epoch is from a rebuilt unit");
            let labels = compiled
                .inputs
                .iter()
                .filter(|path| path.extension().is_some_and(|extension| extension == "rs"))
                .filter_map(|path| {
                    let relative = path.strip_prefix(checkout).ok()?;
                    Label::new(LabelRoot::Checkout, relative.as_os_str().as_encoded_bytes()).ok()
                })
                .collect();
            self.rebuilt.insert(unit.weak, labels);
            self.tag_calls(calls, target, unit.weak, &all, &known_epochs, &sources);
        }
    }

    fn tag_calls(
        &mut self,
        calls: &Calls<'_>,
        target: &Path,
        group: Digest,
        epochs: &BTreeSet<Epoch>,
        known_epochs: &BTreeSet<Epoch>,
        sources: &BTreeSet<&Path>,
    ) {
        for question in calls.log.questions().iter().chain(calls.log.outputs()) {
            // Unidentified helpers may have been started by the compiler. Their
            // recorded inputs apply to every member until their owning epoch is proved.
            if calls.program(question).is_none_or(|program| {
                let epoch = Epoch::of(program);
                epochs.contains(&epoch)
                    || compiler_probe(program.program, epoch, known_epochs)
                    || shared_cargo_input(program.program, question, target, sources)
            }) {
                self.groups
                    .entry((question.order, question.pid))
                    .or_default()
                    .push(group);
            }
        }
    }

    pub(in super::super) fn bind(&self, walked: &mut Walked) {
        for (path, stamp) in &self.files {
            walked.bind_proved_cargo_artifact(path, *stamp);
        }
        if !self.reused.is_empty() {
            walked.require_checkout();
        }
    }

    pub(in super::super) fn proofs(&self) -> fastgate_reuse::CargoProofs<'_> {
        fastgate_reuse::CargoProofs {
            rebuilt: &self.rebuilt,
            script_environments: &self.script_environments,
            reused: &self.reused,
            retired: self.retired.as_ref(),
        }
    }
}

fn compiler_probe(program: CargoProgram, epoch: Epoch, known: &BTreeSet<Epoch>) -> bool {
    matches!(program, CargoProgram::Rustc | CargoProgram::ClippyDriver) && !known.contains(&epoch)
}

fn safe_consumers(calls: &Calls<'_>, path: &Path) -> bool {
    calls
        .on(path)
        .filter(|call| call.act == Act::Open && call.outcome.is_ok())
        .all(|call| read_open(call, path) && calls.program(call).is_some())
}

fn shared_cargo_input(
    program: CargoProgram,
    question: &Question,
    target: &Path,
    sources: &BTreeSet<&Path>,
) -> bool {
    if !matches!(program, CargoProgram::Cargo | CargoProgram::CargoClippy) {
        return false;
    }
    let path = spelled(question);
    // A freshness stat of a source that was opened by a known compiler belongs to
    // its compiler's proof. Cargo's other probes still apply to the whole invocation.
    !path.starts_with(target)
        && !(question.act == Act::Stat && !question.is_access() && sources.contains(path.as_path()))
}

fn miss_reason(why: &fastgate_reuse::Miss) -> &'static str {
    use fastgate_reuse::Miss;
    match why {
        Miss::NoCandidate => "no producer shape",
        Miss::Input { .. } => "producer input refused",
        Miss::Fold(_) => "producer inputs could not be folded",
        Miss::MissingCoverage => "producer coverage was unreadable",
        Miss::Store(_) => "producer pass was unavailable at the validated key",
    }
}
