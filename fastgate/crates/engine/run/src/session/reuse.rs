//! Looking a target's verified pass up before anything of it starts.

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

/// The verified passes that `targets` reuse. One that cannot be keyed keeps the reason in its note
/// and runs fresh.
pub(super) fn look_up<'t>(
    req: &Request<'_>,
    targets: impl IntoIterator<Item = target::In<'t>>,
    cache: Option<&mut verdict_cache::Run<'_>>,
) -> Passes {
    let Some(cache) = cache else {
        return Passes::new();
    };
    if !cache.auditing() {
        return look_up_eligible(req, targets, cache);
    }
    // Remember the whole selection before any refusal.
    let mut leaves = Vec::new();
    let targets = targets.into_iter().inspect(|t| leaves.push(t.name));
    let passes = look_up_eligible(req, targets, cache);
    cache.plan_unkeyed(leaves);
    passes
}

fn look_up_eligible<'t>(
    req: &Request<'_>,
    targets: impl IntoIterator<Item = target::In<'t>>,
    cache: &mut verdict_cache::Run<'_>,
) -> Passes {
    let mut asked = Vec::new();
    for t in targets {
        if !may_reuse(t.name, t.run, cache) {
            continue;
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
    cache.look_up(asked).reused
}

/// The target or part `name` with the environment that keys its pass, when it may reuse one.
pub(super) fn keyed(
    req: &Request<'_>,
    (index, name): (usize, &str),
    (share, slice): (&dyn crate::machine::Share, Option<&super::RunUnit>),
    cache: &verdict_cache::Run<'_>,
) -> Option<(String, BTreeMap<String, String>)> {
    let run = req.config.runs.get(name)?;
    let t = target::In {
        name,
        run,
        index,
        share,
        slice,
        dir: req.dir,
        filter: req.filter,
        part: None,
        compiler: super::BuilderCompiler::Skip,
    };
    if !may_reuse(name, run, cache) {
        return None;
    }
    let configured = t.environment(req);
    let env = keyed_environment(req.config, req.languages, req.root, run, configured)?;
    Some((name.to_owned(), env))
}

/// Whether the target `name` may reuse a verified pass, of all its cases or of those that the run
/// keeps to.
pub fn may_reuse(name: &str, run: &Run, cache: &verdict_cache::Run<'_>) -> bool {
    !matches!(run.kind, RunKind::Parts(_)) && cache.permits(name)
}

/// The environment that the whole target `run` runs with, as its pass is keyed, with
/// `configured` the lease's variables and the target's own. `None` when it cannot be keyed, so
/// the target reuses nothing.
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
    let vars = (&run.pass_env[..], &run.strip_session_env[..]);
    if config.strict_env {
        environment::strict(languages, root, &run.env, vars, configured)
            .map_err(|fault| fault.cause)
    } else {
        environment::kept(root, configured, &run.env, vars)
    }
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
    let chosen = reused.chosen.as_ref();
    Some(TargetReport {
        unmatched: chosen.map_or_else(Vec::new, |chosen| chosen.unmatched.clone()),
        reused: Some(reused),
        skipped,
        ..TargetReport::unmeasured(name, TargetStatus::Passed, path, "reused verdict")
    })
}
