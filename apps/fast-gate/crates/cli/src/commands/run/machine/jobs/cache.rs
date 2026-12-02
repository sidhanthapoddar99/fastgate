//! Look up an ordinary pass before admission and publish only after the exact job retires.

mod report;
mod steps;

use super::{Driver, Failure, LeafOutcome, TargetJob, Work, reports};
use crate::commands::run::ordinary_cache::declared::Declared;
use crate::{
    commands::run::ordinary_cache::{ambient_environment, sample_rate},
    runview::cache::{self, Decision, Note},
};
use fast_gate_cache::ordinary::{Lookup, PassCounts, Results};
use fast_gate_config::RunKind;
use fast_gate_run::session::CommandEnvironment;
use std::{borrow::Cow, ffi::OsString, time::Duration};

struct Recording {
    results: Results,
    selector: String,
    sampled: Option<String>,
    miss: Option<&'static str>,
    declared: Option<Box<Declared>>,
    proof: Proof,
    part: Option<String>,
    needs: Vec<String>,
}

#[derive(Clone, Copy)]
enum Proof {
    Command,
    Junit,
    Compiled,
}

pub(super) enum Plan {
    Run(Pending),
    Hit(Hit),
}

pub(super) struct Hit {
    origin: String,
    declared: bool,
    counts: PassCounts,
    fallthrough: Pending,
}

#[derive(Default)]
pub(super) struct Pending {
    note: Option<String>,
    record: Option<Recording>,
}

impl Pending {
    pub(super) fn traces(&self) -> bool {
        self.record
            .as_ref()
            .is_some_and(|record| record.declared.is_none() && record.sampled.is_none())
    }

    pub(super) fn collects_artifacts(&self) -> bool {
        self.record.as_ref().is_some_and(|record| {
            matches!(record.proof, Proof::Compiled) && record.sampled.is_none()
        })
    }

    pub(super) fn settle(
        self,
        driver: &Driver<'_, '_>,
        target: &str,
        packet: &mut reports::Packet,
    ) -> Result<(), Failure> {
        if let Some(record) = self.record {
            let (decision, why) = record.finish(driver, target, packet);
            apply(driver, target, packet, decision, why)?;
        } else if let Some(why) = self.note {
            apply(driver, target, packet, Decision::Unkeyable, why)?;
        }
        Ok(())
    }
}

pub(super) fn plan(driver: &Driver<'_, '_>, target: &str, part: Option<&str>) -> Plan {
    if !driver.work.result_reuse || !driver.queue.scopes {
        return Plan::Run(Pending::default());
    }
    match prepare(driver, target, part) {
        Ok((mut record, lookup)) => match lookup {
            Lookup::Hit(origin) => {
                let Some(counts) = record.results.pass_counts(&record.selector, &origin) else {
                    return unkeyable(
                        "the passing result's case counts could not be verified".into(),
                    );
                };
                let declared = record.declared.is_some();
                record.miss = Some("another part could not be reused");
                Plan::Hit(Hit {
                    origin,
                    declared,
                    counts,
                    fallthrough: Pending {
                        note: None,
                        record: Some(record),
                    },
                })
            }
            Lookup::Sample(origin) => {
                record.sampled = Some(origin);
                Plan::Run(Pending {
                    note: None,
                    record: Some(record),
                })
            }
            Lookup::Miss(why) => {
                record.miss = Some(why);
                Plan::Run(Pending {
                    note: None,
                    record: Some(record),
                })
            }
            Lookup::Disabled => {
                unkeyable("a sampled verdict disagreed, so the target's cache is disabled".into())
            }
        },
        Err(why) => unkeyable(why),
    }
}

impl Hit {
    pub(super) fn run_with_parts(self) -> Pending {
        self.fallthrough
    }
}

fn prepare(
    driver: &Driver<'_, '_>,
    target: &str,
    part: Option<&str>,
) -> Result<(Recording, Lookup), String> {
    let work = driver.work;
    let loaded = work.loaded;
    let leaf = part.unwrap_or(target);
    let run = &loaded.config.runs[leaf];
    let parent = &loaded.config.runs[target];
    let (proof, program) = match &run.kind {
        RunKind::Command { argv, junit, .. } => {
            let proof = if *junit { Proof::Junit } else { Proof::Command };
            (proof, argv.first().map(String::as_str))
        }
        RunKind::Nextest(_) | RunKind::CargoTest(_) => (Proof::Compiled, Some("cargo")),
        _ => return Err("this runner has no reusable whole-command verdict".into()),
    };
    let preparation = steps::inputs(loaded, parent, run)?;
    let uses_declared = crate::commands::run::ordinary_cache::declared(loaded, target)
        || crate::commands::run::ordinary_cache::declared(loaded, leaf);
    if !preparation.needs.is_empty() && !uses_declared {
        return Err("targets with needed prepare steps require declared inputs".into());
    }
    if matches!(proof, Proof::Compiled) && !uses_declared {
        // A warm Cargo build does not reread every source that produced its existing binary.
        return Err("compiled results require declared build and test inputs".into());
    }
    let environment = environment(loaded, leaf, part.is_none())?;
    let rate = sample_rate()?;
    let results =
        Results::open(driver.home, work.project).map_err(|_| "the results cache is unavailable")?;
    let repo = fast_gate_git::Repo::open(&loaded.root).map_err(|why| why.cause)?;
    let settings = format!("{:?}", (part, run, parent, &preparation.recipes));
    let traced = results.selector(
        &loaded.root,
        &repo.prefix,
        target,
        ["traced", &settings],
        environment.clone(),
    );
    let (selector, declared, lookup) = if uses_declared || results.trace_incomplete(&traced) {
        let selector = results.selector(
            &loaded.root,
            &repo.prefix,
            target,
            ["declared", &settings],
            environment.clone(),
        );
        let prior = results.prior_inputs(&loaded.root, &selector);
        let tools = program
            .map(str::to_owned)
            .into_iter()
            .chain(run.wrap.first().cloned())
            .chain(external_runner(run))
            .chain(preparation.programs)
            .collect();
        let cwd = run.cwd.as_deref().unwrap_or(&loaded.root);
        let declared = Declared::start(
            loaded,
            &[target, leaf],
            cwd,
            tools,
            &environment,
            prior,
            preparation.paths,
        )
        .map_err(|why| why.0)?;
        let lookup =
            results.lookup_declared(&loaded.root, target, &selector, rate, declared.inputs());
        (selector, Some(Box::new(declared)), lookup)
    } else {
        let lookup = results.lookup(&loaded.root, target, &traced, rate);
        (traced, None, lookup)
    };
    Ok((
        Recording {
            results,
            selector,
            sampled: None,
            miss: None,
            declared,
            proof,
            part: part.map(str::to_owned),
            needs: preparation.needs.into_iter().map(str::to_owned).collect(),
        },
        lookup,
    ))
}

pub(super) fn can_prepare_in_leaf(work: &Work<'_>) -> bool {
    let [name] = work.picked.targets.as_slice() else {
        return false;
    };
    let loaded = work.loaded;
    let run = &loaded.config.runs[name];
    work.result_reuse
        && !work.prepare_audit
        && run.prepare_output.is_none()
        && !run.needs.is_empty()
        && !matches!(run.kind, RunKind::Parts(_))
        && crate::commands::run::ordinary_cache::declared(loaded, name)
        && steps::inputs(loaded, run, run).is_ok()
}

fn external_runner(run: &fast_gate_config::Run) -> Option<String> {
    matches!(&run.kind, RunKind::Nextest(settings) if !settings.embedded)
        .then(|| "cargo-nextest".into())
}

fn environment(
    loaded: &fast_gate_config::Loaded,
    target: &str,
    standalone: bool,
) -> Result<Vec<(OsString, OsString)>, &'static str> {
    if standalone
        && let Some(declared) = CommandEnvironment::for_target(&loaded.config, target, &loaded.root)
    {
        return declared
            .stable()
            .map(|env| {
                env.into_iter()
                    .map(|(name, value)| (name.into(), value.into()))
                    .collect()
            })
            .ok_or("the target has no stable cacheable command environment");
    }
    let mut environment: std::collections::BTreeMap<OsString, OsString> =
        ambient_environment().collect();
    environment.extend(
        loaded.config.runs[target]
            .env
            .iter()
            .map(|(name, value)| (OsString::from(name), OsString::from(value))),
    );
    Ok(environment.into_iter().collect())
}

fn unkeyable(why: String) -> Plan {
    Plan::Run(Pending {
        note: Some(why),
        record: None,
    })
}

pub(super) fn hit(
    driver: &Driver<'_, '_>,
    work: &Work<'_>,
    plan: &TargetJob,
    hit: Hit,
) -> Result<LeafOutcome, Failure> {
    report::deliver(driver, work, plan, hit)
}

impl Recording {
    fn label(&self) -> &'static str {
        if self.declared.is_some() {
            "declared"
        } else {
            "ordinary"
        }
    }

    fn finish(
        &self,
        driver: &Driver<'_, '_>,
        target: &str,
        packet: &reports::Packet,
    ) -> (Decision, String) {
        if let Some(origin) = self.sampled.as_ref() {
            if packet.exit == 1 {
                return match self.results.disable(target) {
                    Ok(()) => (
                        Decision::Unkeyable,
                        format!("sampled rerun disagreed with run {origin}. The cache is disabled"),
                    ),
                    Err(_) => (
                        Decision::Unkeyable,
                        "sampled rerun disagreed and disabling reuse failed".into(),
                    ),
                };
            }
            let reason = if packet.exit == 0 {
                "passed"
            } else {
                "could not run"
            };
            return (
                Decision::Miss,
                format!("sampled {} rerun of {origin} {reason}", self.label()),
            );
        }
        let saved = self.publish(driver, target, packet);
        match saved {
            Ok(()) => (
                Decision::Miss,
                format!(
                    "{}. Ran and saved a {} passing result",
                    self.miss.unwrap_or("cache miss"),
                    self.label()
                ),
            ),
            Err(why) => (Decision::Unkeyable, why),
        }
    }

    fn publish(
        &self,
        driver: &Driver<'_, '_>,
        target: &str,
        packet: &reports::Packet,
    ) -> Result<(), String> {
        if packet.exit != 0 {
            return Err("the run did not pass".into());
        }
        if !self.needs.is_empty() {
            self.verify_steps(packet)?;
        }
        let work = driver.work;
        if !work
            .matches
            .and_then(|args| crate::selection::load(args).ok())
            .is_some_and(|loaded| {
                super::Recipe::new(&loaded, &driver.queue.limits) == driver.recipe
            })
        {
            return Err("the run settings changed during the command".into());
        }
        let inputs = if let Some(declared) = &self.declared {
            declared.finish(work.loaded)?
        } else {
            self.traced_inputs(work, packet)?
        };
        let id = packet.worker.document["run_id"]
            .as_str()
            .unwrap_or(work.run_id);
        let artifacts = self.artifacts(work, target, packet)?;
        let cases = &packet.worker.document["cases"];
        let counts = PassCounts {
            passed: cases["passed"]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .and_then(std::num::NonZeroUsize::new)
                .ok_or("the worker reported no passing cases")?,
            skipped: cases["skipped"]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or("the worker did not report a skipped case count")?,
        };
        self.results
            .remember_run(
                &work.loaded.root,
                target,
                &self.selector,
                id,
                inputs,
                (artifacts, counts),
            )
            .map_err(|why| why.0)
    }
    fn verify_steps(&self, packet: &reports::Packet) -> Result<(), String> {
        let steps = packet.worker.document["steps"]
            .as_array()
            .ok_or("the target supplied no prepare verdicts")?;
        if self.needs.iter().all(|name| {
            steps
                .iter()
                .any(|row| row["name"] == *name && row["passed"] == true)
        }) {
            Ok(())
        } else {
            Err("the target did not prove a pass for every needed step".into())
        }
    }

    fn artifacts(
        &self,
        work: &Work<'_>,
        target: &str,
        packet: &reports::Packet,
    ) -> Result<Vec<fast_gate_observe::ordinary::InputStamp>, String> {
        if matches!(self.proof, Proof::Junit) {
            return report::junit(&work.loaded.root, target, self.part.as_deref(), packet)
                .map(|stamp| vec![stamp]);
        }
        if matches!(self.proof, Proof::Command) {
            return Ok(Vec::new());
        }
        let artifacts = packet
            .worker
            .evidence
            .as_ref()
            .map(|fields| &fields.artifacts)
            .filter(|stamps| !stamps.is_empty())
            .ok_or("the runner did not prove its test executables")?;
        let root = work.loaded.root.clone();
        let current = artifacts.clone();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        if !fast_gate_observe::probe::within(deadline, move || {
            fast_gate_observe::ordinary::inputs_match(&root, &current, deadline)
        })
        .unwrap_or(false)
        {
            return Err(format!(
                "a test executable for {target} changed before the job retired"
            ));
        }
        Ok(artifacts.clone())
    }

    fn traced_inputs(
        &self,
        work: &Work<'_>,
        packet: &reports::Packet,
    ) -> Result<Vec<fast_gate_observe::ordinary::InputStamp>, String> {
        let evidence = packet
            .worker
            .evidence
            .as_ref()
            .and_then(|fields| fields.cache.as_ref())
            .ok_or_else(|| "the target produced no trace".to_owned())?;
        let inputs = match evidence {
            Ok(inputs) => inputs,
            Err(why) if why.incomplete => {
                self.results
                    .remember_trace_gap(&self.selector)
                    .map_err(|why| why.0)?;
                return Err(format!(
                    "{}. The next run will use declared inputs",
                    why.why
                ));
            }
            Err(why) => return Err(why.why.clone()),
        };
        let root = work.loaded.root.clone();
        let saved = inputs.clone();
        let deadline = std::time::Instant::now() + Duration::from_millis(650);
        if !fast_gate_observe::probe::within(deadline, move || {
            fast_gate_observe::ordinary::inputs_match(&root, &saved, deadline)
        })
        .unwrap_or(false)
        {
            return Err("an observed input changed before the job retired".into());
        }
        Ok(inputs.clone())
    }
}

pub(super) fn apply(
    driver: &Driver<'_, '_>,
    target: &str,
    packet: &mut reports::Packet,
    decision: Decision,
    why: String,
) -> Result<(), Failure> {
    let note = Note {
        target,
        decision,
        why: Cow::Owned(why),
    };
    packet.worker.document["cache"] = serde_json::json!([&note]);
    if driver.work.explain_cache || !driver.work.quiet {
        use std::fmt::Write as _;
        let _ = writeln!(packet.worker.text, "  cache {} — {}", note.target, note.why);
    }
    let Some(id) = packet.worker.document["run_id"].as_str() else {
        return Ok(());
    };
    if fast_gate_queue::RunId::new(id).is_ok()
        && let Ok((root, _)) = driver
            .home
            .project_dir(fast_gate_home::Area::Runs, driver.work.project)
        && let Ok(dir) = fast_gate_run::folder::Folder::open_private(&root.join(id))
    {
        let _ = cache::retain(&dir, &[note]);
    }
    Ok(())
}
