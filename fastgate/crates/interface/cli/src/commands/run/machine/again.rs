//! The second look at the targets that a run answered from stored passes, once its other targets
//! have run. One of those may have written what an answered target reads, and then the stored pass
//! says nothing about the files as they are now. The run does not start such a target again: it
//! ends with an error, because a second round could move the next one, and it deletes the pass, so
//! the next run starts the target.

use super::Work;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::language::Languages;
use fastgate_run::session::{self, Report};
use fastgate_run::verdict_cache::{self, Answered, Moved, Notes};
use fastgate_store::Home;
use fastgate_workspace::config::Config;
use std::collections::BTreeMap;
use std::path::Path;

/// A reused leaf, its parent steps and the worker's actual grant, if any.
pub(in crate::commands::run) type Leaf = (String, Vec<String>, Option<u64>);

/// Those of `leaves` whose pass no longer matches, `since` being when the run was answered.
pub(in crate::commands::run) fn moved(
    leaves: Vec<Leaf>,
    lease: &[(String, String)],
    (root, config, languages): (&Path, &Config, &Languages<'_>),
    (verdicts, since): (Option<verdict_cache::Run<'_>>, Option<(i64, i64)>),
) -> BTreeMap<String, Moved> {
    let _span = fastgate_base::trace::span("coordinator_reuse");
    let mut missing = BTreeMap::new();
    let mut asked = Vec::new();
    for leaf in leaves {
        let name = leaf.0.clone();
        if verdicts.is_some()
            && let Some(job) = keyed(leaf, lease, (root, config, languages))
        {
            asked.push(job);
        } else {
            missing.insert(name, Moved::default());
        }
    }
    if let Some(verdicts) = verdicts
        && !asked.is_empty()
    {
        missing.extend(verdicts.moved(asked, since));
    }
    missing
}

/// `leaf` with the environment that its pass is keyed by, or `None` when nothing can key it.
pub(super) fn keyed(
    (name, above, grant): Leaf,
    lease: &[(String, String)],
    (root, config, languages): (&Path, &Config, &Languages<'_>),
) -> Option<verdict_cache::Asked> {
    let run = config.runs.get(&name)?;
    let mut environment: BTreeMap<_, _> = lease.iter().cloned().collect();
    let grant = grant.filter(|w| *w != 0);
    let limit = run.kind.command_width().map(u64::from);
    if grant.is_some() || limit.is_some() {
        for key in std::iter::once(fastgate_base::env::THREADS_ENV)
            .chain(fastgate_base::env::TOOL_WIDTH_ENV_NAMES)
        {
            if let Some(value) = environment.get_mut(key) {
                let width = grant.or_else(|| value.parse().ok())?;
                *value = width.min(limit.unwrap_or(width)).to_string();
            }
        }
    }
    environment.extend(run.env.clone());
    let env = session::keyed_environment(config, languages, root, (&name, run), environment)?;
    Some((name, env, above))
}

/// Ends the pass of each leaf of `report` that ran red although `asked` says that nobody looked for
/// its pass. The next run would reuse it over the same files. A green run opens nothing.
pub(in crate::commands::run) fn failed<'v>(
    report: &Report,
    lease: &[(String, String)],
    place: (&Path, &Config, &Languages<'_>),
    asked: impl Fn(&str) -> bool,
    verdicts: impl FnOnce() -> Option<verdict_cache::Run<'v>>,
) {
    let leaves = report.targets.iter().flat_map(|target| {
        let run = place.1.runs.get(&target.name);
        target.red_leaves(run.map_or(&[][..], |run| &run.needs))
    });
    let leaves = leaves.filter(|(name, _)| !asked(name));
    let leaves = leaves.map(|(name, above)| (name.to_owned(), above.to_vec(), None));
    let leaves: Vec<Leaf> = leaves.collect();
    if leaves.is_empty() {
        return;
    }
    let Some(verdicts) = verdicts() else { return };
    // The mark of one that always runs needs its name alone, so nothing can stand in its way.
    let (always, leaves): (Vec<_>, Vec<_>) = leaves
        .into_iter()
        .partition(|(name, ..)| verdicts.always_runs(name));
    for (name, ..) in always {
        verdicts.remember_always_failed(&name);
    }
    let failed = leaves
        .into_iter()
        .filter_map(|leaf| keyed(leaf, lease, place));
    let failed: Vec<_> = failed.collect();
    if !failed.is_empty() {
        verdicts.failed(failed);
    }
}

/// When the run `id` was answered: at the starter's look, or else after the run began.
pub(in crate::commands::run) fn since(answered: Option<&Answered>, id: &str) -> Option<(i64, i64)> {
    let began = || {
        let ms: i64 = id.split('-').next()?.parse().ok()?;
        Some((ms / 1000, ms % 1000 * 1_000_000))
    };
    answered.and_then(|answered| answered.at).or_else(began)
}

impl Work<'_> {
    /// Those of `leaves` whose pass no longer matches, for a run whose folder is `dir`.
    pub(super) fn moved(
        &self,
        home: &Home,
        dir: &Folder,
        leaves: Vec<Leaf>,
        held: Option<&fastgate_queue::Lease>,
    ) -> BTreeMap<String, Moved> {
        let Some(args) = self.reuse.filter(|_| !leaves.is_empty()) else {
            return BTreeMap::new();
        };
        let lease = held.map(|lease| lease.env()).unwrap_or_default();
        self.deciding(home, dir, args, held, |verdicts, config, languages| {
            let since = since(self.answered, self.run_id);
            let place = (self.loaded.root.as_path(), config, languages);
            moved(leaves, &lease, place, (verdicts, since))
        })
    }
}

impl Work<'_> {
    /// Those of the run's targets, each answered whole, whose pass no longer matches.
    pub(in crate::commands::run) fn answers_moved(&self, home: &Home) -> BTreeMap<String, Moved> {
        let leaves = self.picked.targets.iter();
        let leaves: Vec<Leaf> = leaves
            .map(|name| (name.clone(), Vec::new(), None))
            .collect();
        match self.looking_from(home) {
            Some(dir) => self.moved(home, &dir, leaves, None),
            None => leaves
                .into_iter()
                .map(|(name, ..)| (name, Moved::default()))
                .collect(),
        }
    }
}

/// Takes back each pass in `report` that `look` finds moved, when anything of the run ran.
pub(in crate::commands::run) fn check(
    config: &Config,
    (report, notes): (&mut Report, &mut Notes),
    look: impl FnOnce(Vec<Leaf>) -> BTreeMap<String, Moved>,
) {
    let ran = |target: &session::TargetReport| target.reused.is_none();
    if report.steps.is_empty() && !report.targets.iter().any(ran) {
        return;
    }
    let needs: BTreeMap<String, Vec<String>> = (report.targets.iter())
        .filter_map(|target| {
            Some((
                target.name.clone(),
                config.runs.get(&target.name)?.needs.clone(),
            ))
        })
        .collect();
    let leaves = |target: &session::TargetReport| -> Vec<Leaf> {
        let needs = needs.get(&target.name).map_or(&[][..], Vec::as_slice);
        let found = target.reused_leaves(needs);
        found
            .map(|(name, above)| (name.to_owned(), above.to_vec(), None))
            .collect()
    };
    let reused: Vec<Leaf> = report.targets.iter().flat_map(leaves).collect();
    if reused.is_empty() {
        return;
    }
    let moved = look(reused);
    for target in &mut report.targets {
        for (leaf, ..) in leaves(target) {
            if let Some(moved) = moved.get(&leaf) {
                target.take_back(&leaf, refusal(&leaf, moved));
                if let Some(note) = notes.get_mut(&leaf) {
                    note.state = fastgate_cache::ordinary::VerdictState::Fresh;
                    note.why = "its files changed while the run's other targets ran".into();
                }
            }
        }
    }
}

/// Why `target` has no result, what changed, and what the next run does.
pub(in crate::commands) fn refusal(target: &str, moved: &Moved) -> Diagnostic {
    let what = match &moved.path {
        Some(path) => format!("`{path}`, which its result depends on, changed"),
        None if moved.protected => "1 protected input changed".to_owned(),
        None => "a file that its result depends on changed".to_owned(),
    };
    let next = match moved.forgotten {
        true => format!("Run again: the pass is deleted, so the next run runs `{target}` fresh"),
        false => "Run again with `--no-cache`, because the pass could not be deleted".to_owned(),
    };
    let hint = moved
        .hint
        .as_ref()
        .map(|text| format!(". {text}"))
        .unwrap_or_default();
    Diagnostic::error(
        &code::REUSED_PASS_MOVED,
        format!(
            "`{target}` was answered from its last pass, and then {what} while the rest of the run \
             went on. {next}{hint}"
        ),
    )
}
