//! Look up an ordinary pass before admission and publish only after the exact job retires.

mod eligible;
mod grant;
mod prepare;
mod report;
mod steps;
pub(in crate::commands::run) use eligible::{any as any_eligible, why_not as ineligible};
pub(super) use prepare::can_prepare_locally;

use super::{Driver, Failure, LeafOutcome, TargetJob, Work, reports};
use crate::commands::run::ordinary_cache::declared::Declared;
use crate::runview::cache::{self, Decision, Note};
use fastgate_cache::ordinary::{Attempt, Lookup, PassCounts, Results};
use std::{borrow::Cow, time::Duration};

struct Recording {
    results: Results,
    attempt: Attempt,
    selector: String,
    traced: String,
    sampled: Option<String>,
    miss: Option<String>,
    declared: Option<Box<Declared>>,
    proof: Proof,
    needs_grant: bool,
    part: Option<String>,
    needs: Vec<String>,
    rate: fastgate_cache::ordinary::SampleRate,
}

#[derive(Clone, Copy)]
enum Proof {
    Command,
    Junit,
    Compiled,
    Go,
}

impl Proof {
    fn needs_grant(self) -> bool {
        self.needs_artifacts() || matches!(self, Self::Junit)
    }

    fn needs_artifacts(self) -> bool {
        matches!(self, Self::Compiled | Self::Go)
    }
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
        self.record
            .as_ref()
            .is_some_and(|record| record.proof.needs_artifacts() && record.sampled.is_none())
    }

    pub(super) fn reuse_granted(
        &mut self,
        driver: &Driver<'_, '_>,
        target: &str,
        job: &fastgate_queue::jobs::lifecycle::AdmittedJob,
    ) -> Option<Hit> {
        grant::resolve(self, driver, target, job)
    }

    pub(super) fn settle(
        self,
        driver: &Driver<'_, '_>,
        target: &str,
        packet: &mut reports::Packet,
    ) -> Result<(), Failure> {
        // A decision made here replaces the coordinator's note, so it carries the same detail.
        let detailed = |why: String| {
            let runs = &driver.work.loaded.config.runs;
            match driver.work.matches.and_then(|m| cache::detail(m, target, runs)) {
                Some(detail) => format!("{why}. {detail}"),
                None => why,
            }
        };
        if let Some(record) = self.record {
            let (decision, why) = record.finish(driver, target, packet);
            apply(driver, target, packet, decision, detailed(why))?;
        } else if let Some(why) = self.note {
            apply(driver, target, packet, Decision::Unkeyable, detailed(why))?;
        } else if let Some(note) = driver.work.cache_notes.iter().find(|n| n.target == target) {
            // A job names no reason of its own, because only the coordinator knows why it planned
            // no reuse, such as a checkout it could not lock.
            apply(driver, target, packet, note.decision, note.why.to_string())?;
        }
        Ok(())
    }
}

pub(super) fn plan(driver: &Driver<'_, '_>, target: &str, part: Option<&str>) -> Plan {
    if !driver.work.result_reuse || !driver.queue.scopes {
        return Plan::Run(Pending::default());
    }
    match prepare::prepare(driver, target, part) {
        Ok((mut record, lookup)) => match lookup {
            Lookup::Hit(origin) => {
                let Some(counts) = record.results.pass_counts(&record.selector, &origin) else {
                    return unkeyable(
                        "the passing result's case counts could not be verified".into(),
                    );
                };
                let declared = record.declared.is_some();
                record.miss = Some("another part could not be reused".into());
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
        let flaky = packet.worker.document["diagnostics"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|d| d["code"] == fastgate_diag::codes::run::FLAKY_CASE.id);
        if let Some(origin) = self.sampled.as_ref() {
            return self.finish_sample(origin, packet.exit, flaky);
        }
        if flaky {
            return (
                Decision::Unkeyable,
                "a flaky case passed only after a retry".into(),
            );
        }
        let saved = self.publish(driver, target, packet);
        match saved {
            Ok(()) => (
                Decision::Miss,
                format!(
                    "{}. Ran and saved a {} passing result",
                    self.miss.as_deref().unwrap_or("cache miss"),
                    self.label()
                ),
            ),
            Err(why) => (Decision::Unkeyable, why),
        }
    }

    fn finish_sample(&self, origin: &str, exit: u8, flaky: bool) -> (Decision, String) {
        if exit == 1 || flaky {
            let mut reason = format!("sampled rerun disagreed with run {origin}");
            if flaky {
                reason.push_str(" because a case passed only after a retry");
            }
            let note = match self.results.disable(&self.attempt, &reason) {
                Ok(true) => format!("{reason}. The cache is disabled"),
                Ok(false) => "the target's cache was reset during the sampled rerun".into(),
                Err(_) => format!("{reason} and disabling reuse failed"),
            };
            return (Decision::Unkeyable, note);
        }
        let result = if exit == 0 { "passed" } else { "could not run" };
        (
            Decision::Miss,
            format!("sampled {} rerun of {origin} {result}", self.label()),
        )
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
                &self.attempt,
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
    ) -> Result<Vec<fastgate_observe::ordinary::InputStamp>, String> {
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
        if !fastgate_observe::probe::within(deadline, move || {
            fastgate_observe::ordinary::inputs_match(&root, &current, deadline)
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
    ) -> Result<Vec<fastgate_observe::ordinary::InputStamp>, String> {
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
                    .remember_trace_gap(&self.traced)
                    .map_err(|why| why.0)?;
                return Err(format!(
                    "{}. Reuse stays off for it from now on: {}",
                    why.why,
                    prepare::UNTRACEABLE
                ));
            }
            Err(why) => return Err(why.why.clone()),
        };
        let root = work.loaded.root.clone();
        let saved = inputs.clone();
        let deadline = std::time::Instant::now() + Duration::from_millis(650);
        if !fastgate_observe::probe::within(deadline, move || {
            fastgate_observe::ordinary::inputs_match(&root, &saved, deadline)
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
    let redactor =
        fastgate_run::session::run_redactor(&driver.work.loaded.config, driver.work.filter);
    let note = Note {
        target,
        decision,
        why: Cow::Owned(redactor.apply(&why)),
    };
    packet.worker.document["cache"] = serde_json::json!([&note]);
    if driver.work.explain_cache || !driver.work.quiet {
        use std::fmt::Write as _;
        let _ = writeln!(packet.worker.text, "  cache {} — {}", note.target, note.why);
    }
    let Some(id) = packet.worker.document["run_id"].as_str() else {
        return Ok(());
    };
    if fastgate_queue::RunId::new(id).is_ok()
        && let Ok((root, _)) = driver
            .home
            .project_dir(fastgate_home::Area::Runs, driver.work.project)
        && let Ok(dir) = fastgate_run::folder::Folder::open_private(&root.join(id))
    {
        let _ = cache::retain(&dir, &[note]);
    }
    Ok(())
}
