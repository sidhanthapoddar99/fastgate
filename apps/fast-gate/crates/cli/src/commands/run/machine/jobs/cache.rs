//! Look up an ordinary pass before admission and publish only after the exact job retires.

mod report;

use super::{Driver, Failure, LeafOutcome, TargetJob, Work, reports};
use crate::commands::run::ordinary_cache::declared::Declared;
use crate::{
    commands::run::ordinary_cache::{ambient_environment, sample_rate},
    runview::cache::{self, Decision, Note},
};
use fast_gate_cache::ordinary::{Lookup, Results};
use fast_gate_config::RunKind;
use fast_gate_run::session::CommandEnvironment;
use std::{borrow::Cow, ffi::OsString, time::Duration};

pub(super) struct Recording {
    results: Results,
    selector: String,
    sampled: Option<String>,
    declared: Option<Box<Declared>>,
}

pub(super) enum Plan {
    Run {
        note: Option<String>,
        record: Option<Recording>,
    },
    Hit {
        origin: String,
        declared: bool,
    },
}

pub(super) fn plan(driver: &Driver<'_, '_>, target: &str) -> Plan {
    if !driver.work.result_reuse || !driver.queue.scopes {
        return Plan::Run {
            note: None,
            record: None,
        };
    }
    match prepare(driver, target) {
        Ok((mut record, lookup)) => match lookup {
            Lookup::Hit(origin) => Plan::Hit {
                origin,
                declared: record.declared.is_some(),
            },
            Lookup::Sample(origin) => {
                record.sampled = Some(origin);
                Plan::Run {
                    note: None,
                    record: Some(record),
                }
            }
            Lookup::Miss(_) => Plan::Run {
                note: None,
                record: Some(record),
            },
            Lookup::Disabled => {
                unkeyable("a sampled verdict disagreed, so the target's cache is disabled".into())
            }
        },
        Err(why) => unkeyable(why),
    }
}

fn prepare(driver: &Driver<'_, '_>, target: &str) -> Result<(Recording, Lookup), String> {
    let work = driver.work;
    let loaded = work.loaded;
    let run = &loaded.config.runs[target];
    if !matches!(run.kind, RunKind::Command { junit: false, .. }) || !run.needs.is_empty() {
        return Err("this runner has no reusable whole-command verdict".into());
    }
    let environment = environment(loaded, target)?;
    let rate = sample_rate()?;
    let results =
        Results::open(driver.home, work.project).map_err(|_| "the results cache is unavailable")?;
    let settings = format!("{run:?}");
    let traced = results.selector(
        &loaded.root,
        target,
        ["traced", &settings],
        environment.clone(),
    );
    let (selector, declared, lookup) =
        if crate::commands::run::ordinary_cache::declared(loaded, target)
            || results.trace_incomplete(&traced)
        {
            let tools = match &run.kind {
                RunKind::Command { argv, .. } => argv
                    .first()
                    .into_iter()
                    .chain(run.wrap.first())
                    .cloned()
                    .collect(),
                _ => unreachable!("only commands use this cache"),
            };
            let cwd = run.cwd.as_deref().unwrap_or(&loaded.root);
            let declared =
                Declared::start(loaded, target, cwd, tools, &environment).map_err(|why| why.0)?;
            let selector =
                results.selector(&loaded.root, target, ["declared", &settings], environment);
            let lookup = results.lookup_declared(target, &selector, rate, declared.inputs());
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
            declared,
        },
        lookup,
    ))
}

fn environment(
    loaded: &fast_gate_config::Loaded,
    target: &str,
) -> Result<Vec<(OsString, OsString)>, &'static str> {
    if let Some(declared) = CommandEnvironment::for_target(&loaded.config, target, &loaded.root) {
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
    Plan::Run {
        note: Some(why),
        record: None,
    }
}

pub(super) fn hit(
    driver: &Driver<'_, '_>,
    work: &Work<'_>,
    plan: &TargetJob,
    origin: String,
    declared: bool,
) -> Result<LeafOutcome, Failure> {
    report::deliver(driver, work, plan, &origin, declared)
}

impl Recording {
    pub(super) fn traces(&self) -> bool {
        self.declared.is_none() && self.sampled.is_none()
    }

    fn label(&self) -> &'static str {
        if self.declared.is_some() {
            "declared"
        } else {
            "ordinary"
        }
    }

    pub(super) fn settle(
        self,
        driver: &Driver<'_, '_>,
        target: &str,
        packet: &mut reports::Packet,
    ) -> Result<(), Failure> {
        let (decision, why) = self.finish(driver, target, packet);
        apply(driver, target, packet, decision, why)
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
                format!("ran and saved a {} passing result", self.label()),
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
            declared.finish(work.loaded, target)?
        } else {
            self.traced_inputs(work, packet)?
        };
        let id = packet.worker.document["run_id"]
            .as_str()
            .unwrap_or(work.run_id);
        self.results
            .remember(target, &self.selector, id, inputs)
            .map_err(|why| why.0)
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
