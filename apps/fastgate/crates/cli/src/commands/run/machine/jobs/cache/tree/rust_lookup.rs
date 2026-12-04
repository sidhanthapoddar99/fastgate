//! Decide which native Rust cases still need to run from one authenticated test column.

use super::{Hedge, Source, recipe::rust};
use fastgate_cut::{
    Asked, CaseId as Opaque, CaseSet, Credit, Current, Decision, DirtyClass, Expiry, Marks, Relook,
};
use fastgate_passes::{Checkout, KEEP_PASSES};
use fastgate_reuse::{
    CheckedCut, CutTarget, CutUnit, RebuildSnapshot, open_existing_store,
    validate_landing_rust_cut, validate_rust_cut,
};
use fastgate_run::{CaseId, contract::CaseSubset};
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

pub(in crate::commands::run::machine::jobs) struct Authorization {
    pub weak: Digest,
    pub subset: CaseSubset,
    pub hedge: BTreeMap<CaseId, Omission>,
    pub omissions: BTreeMap<CaseId, Omission>,
    pub rebuild: RebuildSnapshot,
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::commands::run::machine::jobs) struct Omission {
    pub id: Opaque,
    pub class: CutUnit,
    pub cohort: Digest,
    pub pass: u64,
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
    let validate = if source.work.landing_reuse {
        validate_landing_rust_cut
    } else {
        validate_rust_cut
    };
    let Some(checked) = validate(
        &store,
        &checkout,
        &prepared.roots,
        weak,
        expiry(source.work.landing_reuse)?,
        1,
        |unit: CutUnit| (rust::class_weak(weak, unit.shape) == unit.weak).then(rust::facts),
    )
    .map_err(|why| why.cause)?
    else {
        return Ok(None);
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
    if !source.work.landing_reuse && !plan.run().any() && !rebuild_changed {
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
        return Ok(None);
    }
    assess_subset(source, target, &checked, &column, &plan, rebuild_changed)
}

fn assess_subset(
    source: &Source<'_, '_>,
    target: &str,
    checked: &CheckedCut,
    column: &CutTarget<'_>,
    before_sample: &fastgate_cut::Plan<'_>,
    rebuild_changed: bool,
) -> Result<Option<Assessed>, String> {
    let Some(rebuild) = checked.rebuild_answers() else {
        return Ok(None);
    };
    let names = retained_names(source, target, column)?;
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
    let mut random = entropy().ok_or("case hedge randomness is unavailable")?;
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
    Ok(partition(
        checked.weak(),
        column,
        &plan,
        &names,
        rebuild.clone(),
    ))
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

/// Verifies exactly the still-omitted cases of the applied job against the final live cut.
pub(in crate::commands::run::machine::jobs) fn omissions_still_pass(
    checked: &CheckedCut,
    expected: Digest,
    applied: &CaseSubset,
    requested: &Authorization,
) -> Result<bool, String> {
    if checked.weak() != expected || checked.rebuild_answers() != Some(&requested.rebuild) {
        return Ok(false);
    }
    let column = checked.target().map_err(|why| why.cause)?;
    let decision = decision(&column, checked, None)?
        .decide(&mut NoRelook)
        .map_err(impossible)?;
    let omitted = applied
        .inventory()
        .iter()
        .filter(|case| !applied.runs(case));
    for case in omitted {
        let Some(proof) = requested.omissions.get(case) else {
            return Ok(false);
        };
        let Some(position) = column.index().find(&proof.id) else {
            return Ok(false);
        };
        if !decision.cut().has(position)
            || omission(&column, position, proof.id).as_ref() != Some(proof)
        {
            return Ok(false);
        }
    }
    Ok(applied.inventory().len() > applied.run().len())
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
    weak: Digest,
    column: &CutTarget<'_>,
    plan: &fastgate_cut::Plan<'_>,
    names: &BTreeMap<Opaque, CaseId>,
    rebuild: RebuildSnapshot,
) -> Option<Assessed> {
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
            selection.omit(column, position, opaque, &name)?;
        }
        selection.inventory.push(name);
    }
    selection.finish(weak, rebuild)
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
    fn omit(
        &mut self,
        column: &CutTarget<'_>,
        position: u32,
        id: Opaque,
        case: &CaseId,
    ) -> Option<()> {
        let proof = omission(column, position, id)?;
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

    fn finish(self, weak: Digest, rebuild: RebuildSnapshot) -> Option<Assessed> {
        if self.bindings.is_empty() || !self.run.iter().any(|name| !is_doc(name)) {
            return None;
        }
        let subset = CaseSubset::new(self.inventory, self.run)
            .ok()?
            .bind_executables(self.bindings)
            .ok()?;
        Some(Assessed::Subset(Authorization {
            weak,
            subset,
            hedge: self.hedge,
            omissions: self.omissions,
            rebuild,
        }))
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
mod tests {
    use super::*;

    #[test]
    fn a_real_subset_requires_matching_omitted_programs_and_a_compiled_run() {
        let a = CaseId("suite one".into());
        let b = CaseId("other omitted".into());
        let docs = CaseId("rustdoc/crate smoke".into());
        let mut selection = Selection {
            inventory: vec![a.clone(), b, docs.clone()],
            run: vec![docs.clone()],
            ..Selection::default()
        };
        assert!(selection.bind("other", Digest([3; 32])).is_some());
        assert!(selection.bind("other", Digest([3; 32])).is_some());
        assert!(selection.bind("other", Digest([4; 32])).is_none());
        assert!(selection.bind("", Digest([3; 32])).is_none());
        selection.run.push(a);
        let Some(Assessed::Subset(authorization)) =
            selection.finish(Digest::default(), RebuildSnapshot::new())
        else {
            panic!("expected a compiled subset with doctests");
        };
        assert!(authorization.subset.runs(&docs));
    }
}
