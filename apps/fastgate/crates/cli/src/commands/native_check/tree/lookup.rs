//! Look up native verdicts at one read-only cut before a checker or writer starts.

use super::{coverage, environment::Variables, facts, weak_with};
use crate::commands::native_check::{cache::Note, coverage::Claim, pick::Pick, shadow::record};
use crate::commands::run::ordinary_cache::sample_rate;
use crate::runview::cache::Decision;
use fastgate_config::Loaded;
use fastgate_home::{Home, ProjectId};
use fastgate_lint::{Ctx, Job, Scope, UnitResult};
use fastgate_passes::{Checkout, Miss as StoreMiss, Store};
use fastgate_reuse::{BatchTiming, Hit, Lookup, Miss, Unit, open_existing_store, validate_batch};
use fastgate_tree::{Digest, Facts};
use fastgate_walk::Roots;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

pub(in super::super) struct Plan {
    entries: BTreeMap<String, Choice>,
    pub generation: Option<u64>,
    validate: Duration,
    pub(in super::super) timing: BatchTiming,
    pub(in super::super) coverage_time: Duration,
}

pub(in super::super) type Group<'a> = (&'a Pick, &'a [Job<'a>], Ctx<'a>);

pub(in super::super) enum Choice {
    Hit(Box<Accepted>),
    Fresh { why: String, try_full: bool },
}

pub(in super::super) struct Accepted {
    pub result: UnitResult,
    pub proof: Box<Hit>,
    pub full: bool,
    pub sample: bool,
}

impl Plan {
    #[allow(clippy::too_many_arguments)]
    pub(in super::super) fn read(
        loaded: &Loaded,
        pick: &Pick,
        jobs: &[Job<'_>],
        ctx: Ctx<'_>,
        home: &Home,
        project: &ProjectId,
        gate_samples: Option<&BTreeSet<String>>,
    ) -> Self {
        let mut plan = Self::for_groups(
            loaded,
            &[(pick, jobs, ctx)],
            (home, project),
            &std::env::vars_os().collect(),
        );
        plan.draw_samples(gate_samples);
        plan
    }

    pub(in super::super) fn for_groups(
        loaded: &Loaded,
        groups: &[Group<'_>],
        (home, project): (&Home, &ProjectId),
        inherited: &Variables,
    ) -> Self {
        let start = Instant::now();
        let mut plan = Self {
            entries: BTreeMap::new(),
            generation: None,
            validate: Duration::ZERO,
            timing: BatchTiming::default(),
            coverage_time: Duration::ZERO,
        };
        if let Err(why) = plan.validate(loaded, groups, home, project, inherited) {
            for job in groups.iter().flat_map(|(_, jobs, _)| jobs.iter()) {
                plan.entries
                    .insert(job.unit.name.clone(), miss(why.clone()));
            }
        }
        plan.validate = start.elapsed();
        let coverage = Instant::now();
        for (pick, _, _) in groups {
            plan.require_coverage(loaded, pick);
        }
        plan.coverage_time = coverage.elapsed();
        plan
    }

    fn validate(
        &mut self,
        loaded: &Loaded,
        groups: &[Group<'_>],
        home: &Home,
        project: &ProjectId,
        inherited: &Variables,
    ) -> Result<(), String> {
        let Some((_, _, ctx)) = groups.first() else {
            return Ok(());
        };
        if groups.iter().all(|(_, jobs, _)| jobs.is_empty()) {
            return Ok(());
        }
        let started = Instant::now();
        let store = open_existing_store(home, project)
            .map_err(|why| why.cause)?
            .ok_or("no native tree store has been initialized")?;
        let checkout = Checkout::of(ctx.root).map_err(|why| why.to_string())?;
        let roots = record::roots(ctx.root).map_err(|why| why.to_string())?;
        let candidates = self.candidates(&store, &checkout, loaded, groups, inherited);
        self.generation = Some(store.generation());
        let (roots, candidates) = self.one_cut(&roots, home, project, candidates);
        let queries: Vec<_> = candidates.iter().map(Candidate::query).collect();
        let preparation = started.elapsed();
        let batch = validate_batch(&store, &checkout, &roots, &queries, ctx.threads)
            .map_err(|why| why.cause)?;
        self.timing = batch.timing;
        self.timing.seal_and_candidates += preparation;
        for (candidate, found) in candidates.iter().zip(batch.units) {
            self.accept(loaded, candidate, found);
        }
        Ok(())
    }

    fn one_cut<'a>(
        &mut self,
        roots: &Roots,
        home: &Home,
        project: &ProjectId,
        candidates: Vec<Candidate<'a>>,
    ) -> (Roots, Vec<Candidate<'a>>) {
        let mut selected = roots.clone();
        let mut compatible = Vec::new();
        for candidate in candidates {
            let unit = candidate.job.unit;
            match record::cargo_roots(&selected, home, project, unit) {
                Ok(roots) => {
                    selected = roots;
                    compatible.push(candidate);
                }
                Err(why) => {
                    self.entries
                        .insert(unit.name.clone(), miss(why.to_string()));
                }
            }
        }
        (selected, compatible)
    }

    fn candidates<'a>(
        &mut self,
        store: &Store,
        checkout: &Checkout,
        loaded: &Loaded,
        groups: &[Group<'a>],
        inherited: &Variables,
    ) -> Vec<Candidate<'a>> {
        let mut candidates = Vec::new();
        for (job, ctx) in groups
            .iter()
            .flat_map(|(_, jobs, ctx)| jobs.iter().map(move |job| (job, *ctx)))
        {
            match Candidate::new(store, checkout, loaded, job, ctx, inherited) {
                Ok(request) => candidates.extend(request),
                Err(why) => {
                    self.entries.insert(job.unit.name.clone(), miss(why));
                }
            }
        }
        candidates
    }

    fn accept(&mut self, loaded: &Loaded, candidate: &Candidate<'_>, found: Lookup) {
        let unit = candidate.job.unit;
        let full = candidate.required.is_some();
        if full
            && !matches!(
                self.entries.get(&unit.name),
                Some(Choice::Fresh { try_full: true, .. })
            )
        {
            return;
        }
        let choice = match found {
            Lookup::Hit(proof) => {
                let rung = loaded.compiled.model().targets[&unit.name].rung;
                match coverage::from_pass(
                    &proof.record,
                    &proof.coverage,
                    &unit.name,
                    &unit.version,
                    unit.tool,
                    rung,
                    candidate.required.as_deref(),
                ) {
                    Ok(result) => Choice::Hit(Box::new(Accepted {
                        result,
                        proof,
                        full,
                        sample: false,
                    })),
                    Err(why) => miss(why),
                }
            }
            Lookup::Miss(why) => Choice::Fresh {
                try_full: allows_full(&why),
                why: why.to_string(),
            },
        };
        self.entries.insert(unit.name.clone(), choice);
    }

    fn require_coverage(&mut self, loaded: &Loaded, pick: &Pick) {
        if pick.gate_sources.is_empty() || !self.all_hit() {
            return;
        }
        let claims: Vec<_> = self
            .entries
            .values()
            .filter_map(|choice| {
                let Choice::Hit(hit) = choice else {
                    return None;
                };
                let rung = loaded.compiled.model().targets[hit.result.name()].rung;
                Some(Claim::of(rung, &hit.result))
            })
            .collect();
        if crate::commands::native_check::coverage::rule_for(pick, &claims).is_some() {
            for entry in self.entries.values_mut() {
                *entry = miss("the stored passes did not cover the gate's changed sources".into());
            }
        }
    }

    fn draw_samples(&mut self, gate_samples: Option<&BTreeSet<String>>) {
        let rate = sample_rate();
        for (target, entry) in &mut self.entries {
            if let Choice::Hit(hit) = entry {
                if let Some(samples) = gate_samples {
                    hit.sample = samples.contains(target);
                    continue;
                }
                match rate.and_then(|rate| {
                    rate.sample()
                        .map_err(|_| "the sample draw could not be read")
                }) {
                    Ok(sample) => hit.sample = sample,
                    Err(why) => *entry = miss(why.into()),
                }
            }
        }
    }

    pub(in super::super) fn ready(&self) -> bool {
        self.entries
            .values()
            .all(|entry| matches!(entry, Choice::Hit(hit) if !hit.sample))
    }

    pub(in super::super) fn speculative_origins(&self) -> impl Iterator<Item = &str> {
        self.entries.values().filter_map(|entry| match entry {
            Choice::Hit(hit) if !hit.sample && hit.proof.record.run.starts_with("pregate-") => {
                Some(hit.proof.record.run.as_str())
            }
            _ => None,
        })
    }

    pub(in super::super) fn has_sample(&self) -> bool {
        self.entries
            .values()
            .any(|entry| matches!(entry, Choice::Hit(hit) if hit.sample))
    }

    fn all_hit(&self) -> bool {
        self.entries
            .values()
            .all(|entry| matches!(entry, Choice::Hit(_)))
    }

    pub(in super::super) fn take(&mut self, job: &Job<'_>) -> Choice {
        self.entries
            .remove(&job.unit.name)
            .unwrap_or_else(|| miss("no native lookup result was obtained".into()))
    }

    pub(in super::super) fn note(&self, job: &Job<'_>, choice: &Choice) -> Note {
        let (decision, lane, why) = match choice {
            Choice::Hit(hit) if hit.sample => return hit.sample_note(job),
            Choice::Hit(hit) => (Decision::Hit, hit.proof.lane.to_string(), hit.origin()),
            Choice::Fresh { why, .. } => (Decision::Miss, "tree".into(), why.clone()),
        };
        note(job, decision, lane, why, self.validate)
    }
}

impl Accepted {
    pub(in super::super) fn sample_note(&self, job: &Job<'_>) -> Note {
        note(
            job,
            Decision::Miss,
            self.proof.lane.to_string(),
            format!("sampled native tree pass from {}", self.proof.record.run),
            self.proof.validate_time,
        )
    }

    fn origin(&self) -> String {
        let check = if self.result.tool() == "clippy" {
            "Clippy"
        } else {
            "native tree"
        };
        format!("reused {check} pass from {}", self.proof.record.run)
    }
}

fn note(job: &Job<'_>, decision: Decision, lane: String, why: String, validate: Duration) -> Note {
    Note {
        target: job.unit.name.clone(),
        decision,
        why,
        lane,
        validate_ms: validate.as_millis().try_into().unwrap_or(u64::MAX),
        shadow: None,
    }
}

struct Candidate<'a> {
    job: &'a Job<'a>,
    weak: Digest,
    facts: Facts,
    required: Option<Vec<String>>,
}

impl<'a> Candidate<'a> {
    fn new(
        store: &Store,
        checkout: &Checkout,
        loaded: &Loaded,
        job: &'a Job<'a>,
        ctx: Ctx<'_>,
        inherited: &Variables,
    ) -> Result<Vec<Self>, String> {
        let exact = weak_with(store, loaded, job, ctx, inherited)?;
        let facts = facts(job.unit.tool, checkout).map_err(|why| why.to_string())?;
        let mut candidates = vec![Self {
            job,
            weak: exact.weak,
            facts: facts.clone(),
            required: None,
        }];
        if matches!(job.scope, Scope::Changed(_)) && !exact.operands.is_empty() {
            let full = Job {
                unit: job.unit,
                scope: Scope::Full,
                limit: job.limit,
            };
            if let Ok(recipe) = weak_with(store, loaded, &full, ctx, inherited) {
                candidates.push(Self {
                    job,
                    weak: recipe.weak,
                    facts,
                    required: Some(exact.operands),
                });
            }
        }
        Ok(candidates)
    }

    fn query(&self) -> Unit<'_> {
        Unit {
            weak: self.weak,
            facts: &self.facts,
        }
    }
}

fn miss(why: String) -> Choice {
    Choice::Fresh {
        why,
        try_full: false,
    }
}

fn allows_full(why: &Miss) -> bool {
    !matches!(
        why,
        Miss::Store(
            StoreMiss::Refused
                | StoreMiss::Quarantined
                | StoreMiss::Unresolved
                | StoreMiss::Moved
                | StoreMiss::Unread
                | StoreMiss::Reset
        )
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_home::{Located, Source};
    use fastgate_lint::{Tool, Unit as Check};
    use std::path::PathBuf;

    #[test]
    fn ordinary_units_and_multiple_artifact_directories_share_the_cut() {
        let scratch = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
        std::fs::create_dir_all(&scratch).unwrap();
        let fixture = tempfile::tempdir_in(scratch.canonicalize().unwrap()).unwrap();
        let checkout = fixture.path().join("checkout");
        for dir in ["a", "b"] {
            std::fs::create_dir_all(checkout.join(dir)).unwrap();
        }
        let home = Home::open(&Located {
            path: fixture.path().join("home"),
            source: Source::Variable,
        })
        .unwrap();
        let project = ProjectId::explicit("artifact-cut").unwrap();
        let first = check("first", Tool::Clippy, "a");
        let same = check("same", Tool::Clippy, "a");
        let other = check("other", Tool::Clippy, "b");
        let ordinary = check("ordinary", Tool::Rustfmt, "");
        for unit in [&first, &other] {
            std::fs::create_dir_all(fastgate_lint::run::clippy_target_dir(
                &home,
                &project,
                &unit.cwd(&checkout),
            ))
            .unwrap();
        }
        let roots = Roots::new(&checkout).unwrap();
        let jobs = [&ordinary, &first, &other, &same].map(|unit| Job {
            unit,
            scope: Scope::Full,
            limit: Duration::from_secs(1),
        });
        let candidates = jobs
            .iter()
            .map(|job| Candidate {
                job,
                weak: Digest::of(job.unit.name.as_bytes()),
                facts: Facts::new(),
                required: None,
            })
            .collect();
        let mut plan = Plan {
            entries: BTreeMap::new(),
            generation: None,
            validate: Duration::ZERO,
            timing: BatchTiming::default(),
            coverage_time: Duration::ZERO,
        };
        let (roots, candidates) = plan.one_cut(&roots, &home, &project, candidates);
        for unit in [&first, &other] {
            let target =
                fastgate_lint::run::clippy_target_dir(&home, &project, &unit.cwd(&checkout));
            assert_eq!(
                roots.place(&record::cargo_class(&target)),
                Some(target.as_path())
            );
        }
        assert_eq!(
            candidates
                .iter()
                .map(|c| c.job.unit.name.as_str())
                .collect::<Vec<_>>(),
            ["ordinary", "first", "other", "same"]
        );
        assert!(plan.entries.is_empty());
    }

    fn check(name: &str, tool: Tool, root: &str) -> Check {
        Check {
            name: name.into(),
            tool,
            root: root.into(),
            paths: Vec::new(),
            launcher: Vec::new(),
            executable: None,
            version: String::new(),
            project_file: None,
            args: Vec::new(),
        }
    }
}
