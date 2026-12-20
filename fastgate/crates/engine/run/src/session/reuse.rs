//! Looking a target's verified pass up before anything of it starts, its steps included.

use super::{Request, ReusedPass, TargetReport, environment, target};
use crate::language::Languages;
use crate::verdict::TargetStatus;
use crate::verdict_cache;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_workspace::config::{Config, Run, RunKind};
use std::collections::BTreeMap;
use std::path::Path;

/// The passes that some targets of the run reuse, by target, each with its skipped cases.
pub(super) type Passes = BTreeMap<String, verdict_cache::Reused>;

/// The verified passes that `targets` reuse. `above` are the steps that the `parts` target running
/// them needs. One that cannot be keyed keeps the reason in its note and runs fresh.
pub(super) fn look_up<'t>(
    req: &Request<'_>,
    targets: impl IntoIterator<Item = target::In<'t>>,
    above: &[String],
    cache: Option<&mut verdict_cache::Run<'_>>,
    done: &mut super::steps::Done,
) -> Passes {
    let Some(cache) = cache else {
        return Passes::new();
    };
    if !cache.auditing() {
        return look_up_eligible(req, targets, above, cache, done);
    }
    // Remember the whole selection before any refusal, including a project's own driver.
    let mut leaves = Vec::new();
    let targets = targets.into_iter().inspect(|t| leaves.push(t.name));
    let passes = look_up_eligible(req, targets, above, cache, done);
    cache.plan_unkeyed(leaves);
    passes
}

fn look_up_eligible<'t>(
    req: &Request<'_>,
    targets: impl IntoIterator<Item = target::In<'t>>,
    above: &[String],
    cache: &mut verdict_cache::Run<'_>,
    done: &mut super::steps::Done,
) -> Passes {
    if req.prepared.is_some_and(|job| job.failed.is_some()) {
        return Passes::new();
    }
    let mut asked = Vec::new();
    let mut consumer = None;
    let prepared = req.prepared.is_some_and(|job| job.failed.is_none());
    for t in targets {
        if !eligible(req, &t, cache) {
            continue;
        }
        if prepared {
            // A prepared job is one whole target or one part.
            consumer = Some(t.name);
        }
        match whole_environment(
            req.config,
            req.languages,
            req.root,
            (t.name, t.run),
            t.environment(req),
        ) {
            Ok(env) => asked.push((t.name.to_owned(), env)),
            Err(why) => cache.refuse(t.name, format!("{why}, so no key can hold it")),
        }
    }
    if let (Some(name), Some(job)) = (consumer, req.prepared) {
        cache.expect_preparation(name, &job.seal);
    }
    let mut decision = cache.look_up(asked, above);
    if let Some(name) = consumer
        && let Some(job) = req.prepared
        && cache
            .verify_preparation(name, decision.snapshots.get(name), &job.seal)
            .is_err()
    {
        decision.reused.remove(name);
        let first = job.passed.first().map_or(name, String::as_str);
        done.unverified(cache.blocked_preparation(name, first, &job.seal, req.invocation_folder));
    }
    decision.reused
}

/// Whether the run keeps every case of the target or of the packages it narrows the target to, and
/// the config permits reusing its pass.
pub(super) fn eligible(
    req: &Request<'_>,
    t: &target::In<'_>,
    cache: &verdict_cache::Run<'_>,
) -> bool {
    req.filter.is_none() && may_reuse(t.name, t.run, cache)
}

/// Whether the target `name` may reuse a verified pass. A run that a filter keeps to some of its
/// cases reuses nothing, whatever this says.
pub fn may_reuse(name: &str, run: &Run, cache: &verdict_cache::Run<'_>) -> bool {
    !matches!(run.kind, RunKind::Parts(_)) && cache.permits(name)
}

/// The environment the whole target `name`, which is `run`, runs with, as its pass is keyed, with
/// `configured` the lease's variables and the target's own. `None` when it cannot be keyed, so
/// the target reuses nothing.
pub fn keyed_environment(
    config: &Config,
    languages: &Languages<'_>,
    root: &Path,
    (name, run): (&str, &Run),
    configured: BTreeMap<String, String>,
) -> Option<BTreeMap<String, String>> {
    whole_environment(config, languages, root, (name, run), configured).ok()
}

fn whole_environment(
    config: &Config,
    languages: &Languages<'_>,
    root: &Path,
    (name, run): (&str, &Run),
    configured: BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, String> {
    let mut env = if config.strict_env {
        environment::strict(config, languages, root, &run.env, configured)
            .map_err(|fault| fault.cause)?
    } else {
        environment::kept(root, configured, &run.env, &config.pass_env)?
    };
    if connections_unseen(config, name, run) {
        env.retain(|name, value| !fastgate_base::env::leads_to_database(name, value));
    }
    Ok(env)
}

/// Whether no process of the target `name`, which is `run`, can see a variable that leads to a
/// database: every launch of a command or per-file target with a database is bound to its copy,
/// which takes such variables away, and no step runs before it, its own or one of a `parts` target
/// above it. A build tool or a step may read them, so other targets keep them in their key.
fn connections_unseen(config: &Config, name: &str, run: &Run) -> bool {
    run.database.is_some()
        && matches!(run.kind, RunKind::Command { .. } | RunKind::PerFile(_))
        && !a_step_runs_before(config, name)
}

/// Whether a step runs before the target `name`: one it needs, or one a `parts` target that runs
/// it, at any depth, needs. The same for every way the target is run, so its key is too.
fn a_step_runs_before(config: &Config, name: &str) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    let mut next = vec![name];
    while let Some(name) = next.pop() {
        if !seen.insert(name) {
            continue;
        }
        if config
            .runs
            .get(name)
            .is_some_and(|run| !run.needs.is_empty())
        {
            return true;
        }
        let above = config.runs.iter().filter(|(_, run)| {
            matches!(&run.kind, RunKind::Parts(parts) if parts.iter().any(|part| part == name))
        });
        next.extend(above.map(|(parent, _)| parent.as_str()));
    }
    false
}

/// The report of `name`, which reuses a verified pass, after its log in `dir` names the run the
/// pass came from. `None` when the log cannot be written, so the target runs fresh instead.
pub fn reused_report(
    dir: &Folder,
    name: &str,
    reused: ReusedPass,
    skipped: usize,
) -> Option<TargetReport> {
    let log = format!("{name}.log");
    dir.replace(
        &log,
        format!("Reused pass from run {}\n", reused.origin).as_bytes(),
    )
    .ok()?;
    let path = dir.path().join(log);
    Some(TargetReport {
        reused: Some(reused),
        skipped,
        ..TargetReport::unmeasured(name, TargetStatus::Passed, path, "reused verdict")
    })
}
