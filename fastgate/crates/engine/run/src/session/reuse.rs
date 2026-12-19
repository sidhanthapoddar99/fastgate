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
    let mut asked = Vec::new();
    let mut consumer = None;
    for t in targets {
        if !eligible(req, &t, cache) {
            continue;
        }
        if req
            .prepared
            .is_some_and(|prepared| prepared.failed.is_none())
        {
            // A prepared job is one whole target or one part.
            consumer = Some(t.name);
        }
        match whole_environment(
            req.config,
            req.languages,
            req.root,
            t.run,
            t.environment(req),
        ) {
            Ok(env) => asked.push((t.name.to_owned(), env)),
            Err(why) => cache.refuse(t.name, format!("{why}, so no key can hold it")),
        }
    }
    let mut decision = cache.look_up(asked, above);
    if let Some(name) = consumer
        && let Err(mismatch) = cache.verify_preparation(name, decision.snapshots.get(name))
    {
        decision.reused.remove(name);
        done.unverified(mismatch);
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

/// The environment the whole target `run` runs with, as its pass is keyed, with `configured` the
/// lease's variables and the target's own. `None` when it cannot be keyed, so the target reuses
/// nothing.
pub fn keyed_environment(
    config: &Config,
    languages: &Languages<'_>,
    root: &Path,
    run: &Run,
    configured: BTreeMap<String, String>,
) -> Option<BTreeMap<String, String>> {
    whole_environment(config, languages, root, run, configured).ok()
}

fn whole_environment(
    config: &Config,
    languages: &Languages<'_>,
    root: &Path,
    run: &Run,
    configured: BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, String> {
    let mut env = if config.strict_env {
        environment::strict(config, languages, root, &run.env, configured)
            .map_err(|fault| fault.cause)?
    } else {
        environment::kept(root, configured, &run.env, &config.pass_env)?
    };
    if connections_unseen(run) {
        env.retain(|name, value| !fastgate_base::env::leads_to_database(name, value));
    }
    Ok(env)
}

/// Whether no process of `run` can see a variable that leads to a database: every launch of a
/// command or per-file target with a database is bound to its copy, which takes such variables
/// away, and no step runs before it. A build tool or a step may read them, so other targets keep
/// them in their key.
fn connections_unseen(run: &Run) -> bool {
    run.database.is_some()
        && run.needs.is_empty()
        && matches!(run.kind, RunKind::Command { .. } | RunKind::PerFile(_))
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
