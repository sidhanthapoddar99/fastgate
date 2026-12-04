//! Decide which native Rust cases still need to run from one authenticated test column.

mod authorization;
mod runtime;

use super::{Hedge, Source, recipe::rust};
pub(in crate::commands::run::machine::jobs) use authorization::Authorization;
pub(super) use authorization::{Omission, live_claims, omissions_still_pass};
use fastgate_cut::{
    Asked, CaseId as Opaque, CaseSet, Credit, Current, Decision, DirtyClass, Expiry, Marks, Relook,
};
use fastgate_passes::{Checkout, KEEP_PASSES};
use fastgate_reuse::{
    CheckedCut, CutTarget, CutUnit, RebuildSnapshot, open_existing_store,
    validate_landing_rust_cut, validate_runtime_rust_cut, validate_rust_cut,
};
use fastgate_run::{
    CaseId,
    contract::{CaseSubset, RustCaseMode},
};
use fastgate_tree::Digest;
use std::collections::{BTreeMap, btree_map::Entry};
use std::convert::Infallible;
use std::fs::File;
use std::io::Read;
use std::num::NonZeroUsize;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(in crate::commands::run::machine::jobs) enum Assessed {
    AllHit {
        recipe: Hedge,
        origin: String,
        passed: NonZeroUsize,
        validate: Duration,
    },
    Subset(Authorization),
}

/// The caller holds the checkout lock. A partial plan still needs worker-side producer proof and
/// the coordinator's final live assessment before any omitted verdict can be credited.
pub(in crate::commands::run::machine::jobs) fn assess(
    source: &Source<'_, '_>,
    target: &str,
) -> Result<Option<Assessed>, String> {
    let began = Instant::now();
    let prepared = rust::prepare(source, target)?;
    let Some(store) =
        open_existing_store(source.home, source.work.project).map_err(|why| why.cause)?
    else {
        return Ok(None);
    };
    let weak = store
        .weak_for_target(target, &prepared.recipe)
        .map_err(|why| why.cause)?;
    let checkout = Checkout::of(prepared.roots.checkout()).map_err(|why| why.to_string())?;
    let Some(checked) = validate(source, &prepared, &store, &checkout, weak)? else {
        return if prepared.mode == RustCaseMode::RetiredExecutables {
            Err("no verified Rust runtime column matched this recipe and checkout".into())
        } else {
            Ok(None)
        };
    };
    if source.work.landing_reuse {
        store
            .confirm_target_weak(target, &prepared.recipe, weak)
            .map_err(|why| why.cause)?;
    }
    let column = checked.target().map_err(|why| why.cause)?;
    let rebuild_changed = checked
        .changed
        .iter()
        .any(|&label| column.is_rebuild(label));
    let plan = decision(&column, &checked, None)?
        .decide(&mut NoRelook)
        .map_err(impossible)?;
    if prepared.mode == RustCaseMode::TracedProducer
        && !source.work.landing_reuse
        && !plan.run().any()
        && !rebuild_changed
    {
        return Ok(all_hit(
            weak,
            &checked,
            &column,
            &checkout,
            store.generation(),
            began.elapsed(),
        ));
    }
    if !plan.cut().any() {
        return if let Some(revisions) = checked.runtime_revisions() {
            Err(format!(
                "the Rust runtime cut had no reusable cases ({} cases, {} changed labels, {} revisioned classes, {} refused cases, {} pending cases)",
                column.index().cases(),
                checked.changed.len(),
                revisions.len(),
                checked.marks.refused.ids().len(),
                checked.marks.pending.ids().len(),
            ))
        } else {
            Ok(None)
        };
    }
    assess_subset(source, target, &checked, &column, &plan, rebuild_changed)
}

fn validate(
    source: &Source<'_, '_>,
    prepared: &rust::Rust,
    store: &fastgate_passes::Store,
    checkout: &Checkout,
    weak: Digest,
) -> Result<Option<CheckedCut>, String> {
    let landing = source.work.landing_reuse;
    let expiry = expiry(landing)?;
    let facts = |unit: CutUnit| (rust::class_weak(weak, unit.shape) == unit.weak).then(rust::facts);
    let result = match (prepared.mode, landing) {
        (RustCaseMode::RetiredExecutables, _) => validate_runtime_rust_cut(
            store,
            checkout,
            &prepared.roots,
            weak,
            (expiry, landing),
            1,
            facts,
        ),
        (RustCaseMode::TracedProducer, true) => {
            validate_landing_rust_cut(store, checkout, &prepared.roots, weak, expiry, 1, facts)
        }
        (RustCaseMode::TracedProducer, false) => {
            validate_rust_cut(store, checkout, &prepared.roots, weak, expiry, 1, facts)
        }
    };
    result.map_err(|why| why.cause)
}

fn assess_subset(
    source: &Source<'_, '_>,
    target: &str,
    checked: &CheckedCut,
    column: &CutTarget<'_>,
    before_sample: &fastgate_cut::Plan<'_>,
    rebuild_changed: bool,
) -> Result<Option<Assessed>, String> {
    let mode = source.work.rust_case_mode;
    let names = retained_names(source, target, column)?;
    let mut random = entropy().ok_or("case hedge randomness is unavailable")?;
    if mode == RustCaseMode::RetiredExecutables {
        if names.len() != column.index().cases() as usize {
            return Err("the retained Rust case names do not cover the sealed inventory".into());
        }
        return runtime::plan(checked.weak(), column, before_sample, &names, &mut random)
            .map(Some)
            .ok_or_else(|| {
                "the Rust case plan could not bind its full inventory and hedge".into()
            });
    }
    let Some(rebuild) = checked.rebuild_answers() else {
        return Ok(None);
    };
    let force = if rebuild_changed
        && !before_sample.run().ones().any(|pos| {
            before_sample
                .case_id(pos)
                .and_then(|id| names.get(&id))
                .is_some_and(|case| !is_doc(case))
        }) {
        before_sample
            .cut()
            .ones()
            .filter_map(|pos| before_sample.case_id(pos))
            .find(|id| names.get(id).is_some_and(|case| !is_doc(case)))
    } else {
        None
    };
    let decision = decision(
        column,
        checked,
        if source.work.landing_reuse {
            None
        } else {
            force
        },
    )?;
    let plan = if source.work.landing_reuse {
        decision
            .decide(&mut NoRelook)
            .map_err(impossible)?
            .with_landing_hedge(&mut random, |id| {
                names.get(&id).is_some_and(|name| !is_doc(name))
            })
    } else {
        decision
            .decide_with_hedge(&mut NoRelook, &mut random)
            .map_err(impossible)?
    };
    if !plan.cut().any() {
        return Ok(None);
    }
    Ok(partition(column, &plan, &names, mode)
        .and_then(|selection| selection.finish(checked.weak(), mode, Some(rebuild.clone())))
        .map(Assessed::Subset))
}

pub(super) fn expiry(landing: bool) -> Result<Expiry, String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|why| why.to_string())?;
    Ok(Expiry {
        now: now.as_secs(),
        keep: if landing {
            fastgate_reuse::LANDING_PASS_AGE
        } else {
            KEEP_PASSES
        }
        .as_secs(),
    })
}

fn decision<'a>(
    column: &'a CutTarget<'a>,
    checked: &CheckedCut,
    force: Option<Opaque>,
) -> Result<Decision<'a>, String> {
    let changed: Vec<_> = checked
        .changed
        .iter()
        .copied()
        .filter(|&label| !column.is_rebuild(label))
        .collect();
    let amended = force.map(|force| Marks {
        expiry: Expiry {
            now: checked.marks.expiry.now,
            keep: checked.marks.expiry.keep,
        },
        refused: checked.marks.refused.clone(),
        pending: checked.marks.pending.clone(),
        sampled: CaseSet::new(
            checked
                .marks
                .sampled
                .ids()
                .iter()
                .copied()
                .chain([force])
                .collect::<Vec<_>>(),
        ),
    });
    Decision::new(
        column.index(),
        Current::Sealed,
        amended.as_ref().unwrap_or(&checked.marks),
        &changed,
    )
    .map_err(|why| why.to_string())
}

fn all_hit(
    weak: Digest,
    checked: &CheckedCut,
    column: &CutTarget<'_>,
    checkout: &Checkout,
    generation: u64,
    validate: Duration,
) -> Option<Assessed> {
    // Zero-work credit also depends on unchanged producer questions for the entire inventory.
    let common = column
        .labels()
        .find(|&label| matches!(column.index().asked(label), Asked::Every))?;
    let producer_key = column.label(common)?.unit.key;
    let count = column.index().cases();
    if (0..count).any(|position| cohort(column, position).is_none()) {
        return None;
    }
    let origin = checked.origin()?;
    fastgate_queue::RunId::new(origin).ok()?;
    // A gate draw follows this exact checkout and retired column, even if its producer
    // is unchanged across successive runs. This column has no foreign pass to train.
    let mut publication = producer_key.0.to_vec();
    publication.extend_from_slice(origin.as_bytes());
    Some(Assessed::AllHit {
        recipe: Hedge {
            weak,
            cross_key: None,
            elevated: false,
            strong: Digest::of(&publication),
            producer: Some(Digest::of(&checkout.identity())),
            counts: (u64::from(count), 0),
            generation,
            finished_ms: 0,
            duration_ms: 0,
            landing_calibrated: false,
        },
        origin: origin.to_owned(),
        passed: NonZeroUsize::new(count as usize)?,
        validate,
    })
}

pub(super) fn entropy() -> Option<fastgate_cut::SplitMix64> {
    let mut seed = [0; 8];
    File::open("/dev/urandom")
        .ok()?
        .read_exact(&mut seed)
        .ok()?;
    Some(fastgate_cut::SplitMix64::new(u64::from_ne_bytes(seed)))
}

struct NoRelook;

impl Relook for NoRelook {
    type Error = Infallible;

    fn relook(&mut self, _: &DirtyClass<'_>) -> Result<Credit, Infallible> {
        Ok(Credit::default())
    }
}

fn impossible(never: Infallible) -> String {
    match never {}
}

fn retained_names(
    source: &Source<'_, '_>,
    target: &str,
    column: &CutTarget<'_>,
) -> Result<BTreeMap<Opaque, CaseId>, String> {
    let Some(keys) = source.home.existing_case_keys().map_err(|why| why.cause)? else {
        return Ok(BTreeMap::new());
    };
    let Some(reader) = fastgate_timings::open_reader(source.home).map_err(|why| why.cause)? else {
        return Ok(BTreeMap::new());
    };
    let history = fastgate_timings::case_history(&reader, source.work.project.as_str(), target)
        .map_err(|why| why.cause)?;
    let redact =
        fastgate_run::session::run_redactor(&source.work.loaded.config, source.work.filter);
    let mut names = BTreeMap::new();
    for row in history {
        if redact.apply(&row.case_id) != row.case_id {
            continue;
        }
        let id = Opaque(keys.case_digest(&row.case_id));
        if column.index().find(&id).is_some()
            && row.case_key == Digest(id.0).to_string()
            && names.insert(id, CaseId(row.case_id)).is_some()
        {
            return Err("the retained case names disagree with the sealed Rust inventory".into());
        }
    }
    Ok(names)
}

fn cohort(column: &CutTarget<'_>, position: u32) -> Option<Digest> {
    column
        .cohort(position)
        .filter(|digest| *digest != Digest::default())
}

fn partition(
    column: &CutTarget<'_>,
    plan: &fastgate_cut::Plan<'_>,
    names: &BTreeMap<Opaque, CaseId>,
    mode: RustCaseMode,
) -> Option<Selection> {
    let mut selection = Selection::default();
    for position in 0..column.index().cases() {
        let opaque = plan.case_id(position)?;
        let name = names.get(&opaque)?.clone();
        if is_doc(&name) || plan.run().has(position) {
            if !is_doc(&name) && plan.hedge().has(position) {
                let proof = omission(column, position, opaque)?;
                selection.hedge.insert(name.clone(), proof);
            }
            selection.run.push(name.clone());
        } else {
            let proof = omission(column, position, opaque)?;
            if mode == RustCaseMode::RetiredExecutables {
                selection.hedge.insert(name.clone(), proof.clone());
            }
            selection.omit(&name, proof)?;
        }
        selection.inventory.push(name);
    }
    Some(selection)
}

#[derive(Default)]
struct Selection {
    inventory: Vec<CaseId>,
    run: Vec<CaseId>,
    hedge: BTreeMap<CaseId, Omission>,
    bindings: BTreeMap<String, [u8; 32]>,
    omissions: BTreeMap<CaseId, Omission>,
}

impl Selection {
    fn omit(&mut self, case: &CaseId, proof: Omission) -> Option<()> {
        self.bind(case.group()?, proof.cohort)?;
        self.omissions
            .insert(case.clone(), proof)
            .is_none()
            .then_some(())
    }

    fn bind(&mut self, group: &str, cohort: Digest) -> Option<()> {
        if group.is_empty() {
            return None;
        }
        match self.bindings.entry(group.into()) {
            Entry::Occupied(binding) => (*binding.get() == cohort.0).then_some(()),
            Entry::Vacant(binding) => {
                binding.insert(cohort.0);
                Some(())
            }
        }
    }

    fn finish(
        self,
        weak: Digest,
        mode: RustCaseMode,
        rebuild: Option<RebuildSnapshot>,
    ) -> Option<Authorization> {
        if self.bindings.is_empty() || !self.run.iter().any(|name| !is_doc(name)) {
            return None;
        }
        let subset = CaseSubset::new(self.inventory, self.run)
            .ok()?
            .with_mode(mode)
            .bind_executables(self.bindings)
            .ok()?;
        Some(Authorization {
            weak,
            subset,
            hedge: self.hedge,
            omissions: self.omissions,
            rebuild,
        })
    }
}

fn omission(column: &CutTarget<'_>, position: u32, id: Opaque) -> Option<Omission> {
    Some(Omission {
        id,
        class: column.unit(column.index().class(position)?)?,
        cohort: cohort(column, position)?,
        pass: column.index().pass(position)?,
    })
}

fn is_doc(id: &CaseId) -> bool {
    id.group()
        .is_some_and(|group| group.starts_with("rustdoc/"))
}

#[cfg(test)]
mod tests;
