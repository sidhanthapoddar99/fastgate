//! The second look at the targets that a run answered from stored passes, once its other targets
//! have run. One of those may have written what an answered target reads, and then the stored pass
//! says nothing about the files as they are now. So the target has no result here, and its pass is
//! deleted. When nothing else is missing, the run's last round starts it. That round ends here too,
//! and it is the last one, because each round could move the next target.

use super::Work;
use crate::commands::run::Stands;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_run::language::Languages;
use fastgate_run::session::{self, Report};
use fastgate_run::verdict_cache::{self, Answered, Moved, Notes};
use fastgate_store::Home;
use fastgate_workspace::config::{Config, Loaded};
use fastgate_workspace::select::Pattern;
use fastgate_workspace::select::chosen::Chosen;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::SystemTime;

/// The variables of the run's lease, and where the process that uses them stands.
type Lease<'a> = (&'a [(String, String)], Stands);

/// Every reused command has a full earlier snapshot from gate admission.
pub(in crate::commands::run) fn carried(earlier: &Answered, leaves: &[String]) -> bool {
    !leaves.is_empty()
        && earlier.passes.len() == leaves.len()
        && earlier.passes.values().all(|pass| pass.snapshot.is_some())
}

/// One fresh look can confirm carried passes after a sibling ran. On a mismatch
/// the ordinary path names the change and withdraws the affected passes.
pub(in crate::commands::run) fn confirm(
    leaves: &[String],
    lease: Lease<'_>,
    place: (&Path, &Config, &Languages<'_>),
    run: Option<verdict_cache::Run<'_>>,
    earlier: &Answered,
) -> bool {
    let Some(run) = run else { return false };
    let keyed = |name: &String| keyed_leaf(name, lease, place);
    let asked: Vec<_> = leaves.iter().filter_map(keyed).collect();
    run.confirm_commands(&asked, earlier, false)
}

/// Those of `leaves`, which reused a pass, whose pass no longer matches, `since` being when the run was answered.
pub(in crate::commands::run) fn moved(
    leaves: Vec<String>,
    lease: Lease<'_>,
    place: (&Path, &Config, &Languages<'_>),
    (verdicts, since): (Option<verdict_cache::Run<'_>>, Option<(i64, i64)>),
) -> BTreeMap<String, Moved> {
    let _span = fastgate_base::trace::span("coordinator_reuse");
    let mut missing = BTreeMap::new();
    let mut asked = Vec::new();
    for leaf in leaves {
        let keyed = (verdicts.as_ref()).and_then(|_| keyed_leaf(&leaf, lease, place));
        match keyed {
            Some(job) => asked.push(job),
            None => _ = missing.insert(leaf, Moved::default()),
        }
    }
    if let Some(verdicts) = verdicts
        && !asked.is_empty()
    {
        missing.extend(verdicts.moved(asked, since));
    }
    missing
}

/// The leaf `name` with the environment that its pass is keyed by, the lease's variables and its
/// own over fastgate's, or `None` when nothing can key it. No key holds how wide the lease lets it
/// run.
pub(crate) fn keyed_leaf(
    name: &str,
    (lease, stands): Lease<'_>,
    (root, config, languages): (&Path, &Config, &Languages<'_>),
) -> Option<verdict_cache::Asked> {
    let run = config.runs.get(name)?;
    let mut environment: BTreeMap<_, _> = lease.iter().cloned().collect();
    environment.extend(run.env.clone());
    let mut env = session::keyed_environment(config, languages, root, run, environment)?;
    env.retain(|name, _| !stands.hides(name));
    Some((name.to_owned(), env))
}

/// Ends the passes of `leaves`, which were red in a run that looked for no pass of them, over files
/// that count as unknown when they were written after `since`. Says whether none of them can answer
/// any more.
pub(in crate::commands::run) fn failed(
    leaves: &[&str],
    lease: Lease<'_>,
    place: (&Path, &Config, &Languages<'_>),
    (verdicts, since): (&mut verdict_cache::Run<'_>, SystemTime),
) -> bool {
    let (mut asked, mut unkeyed) = (Vec::new(), BTreeSet::new());
    for leaf in leaves {
        match keyed_leaf(leaf, lease, place) {
            Some(job) => asked.push(job),
            None => _ = unkeyed.insert((*leaf).to_owned()),
        }
    }
    verdicts.failed(&asked, &unkeyed, Some(since))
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
        leaves: Vec<String>,
        (held, stands): (Option<&fastgate_queue::Lease>, Stands),
        placement: Option<fastgate_run::placement::Placement>,
    ) -> BTreeMap<String, Moved> {
        let Some(args) = self.reuse.filter(|_| !leaves.is_empty()) else {
            return BTreeMap::new();
        };
        let lease = held.map(|lease| lease.env()).unwrap_or_default();
        if held.is_some()
            && let Some(earlier) = self.answered.filter(|a| carried(a, &leaves))
        {
            let confirmed = self.deciding_placed(
                home,
                dir,
                args,
                held,
                placement.clone(),
                |run, config, languages| {
                    let place = (self.loaded.root.as_path(), config, languages);
                    confirm(&leaves, (&lease, stands), place, run, earlier)
                },
            );
            if confirmed {
                return BTreeMap::new();
            }
        }
        self.deciding_placed(
            home,
            dir,
            args,
            held,
            placement,
            |verdicts, config, languages| {
                let since = since(self.answered, self.run_id);
                let place = (self.loaded.root.as_path(), config, languages);
                moved(leaves, (&lease, stands), place, (verdicts, since))
            },
        )
    }
}

impl Work<'_> {
    /// Whether stored passes answered a part of the run before it asked the queue. Until its grant
    /// came, a run in another worktree could end one of them.
    pub(in crate::commands::run) fn waited_with_answers(&self) -> bool {
        self.answered
            .is_some_and(|answered| !answered.passes.is_empty())
    }

    /// Those of the run's targets, each answered whole, whose pass no longer matches. This process
    /// `stands` outside a lease or inside one.
    pub(in crate::commands::run) fn answers_moved(
        &self,
        home: &Home,
        stands: Stands,
    ) -> BTreeMap<String, Moved> {
        self.leaves_moved(home, &self.picked.targets, stands)
    }

    /// Those of `targets` whose stored pass no longer matches right now. Multi-part targets expand
    /// to their leaves.
    pub(in crate::commands::run) fn leaves_moved(
        &self,
        home: &Home,
        targets: &[String],
        stands: Stands,
    ) -> BTreeMap<String, Moved> {
        let leaves: Vec<String> = targets
            .iter()
            .flat_map(|name| self.loaded.config.execution_names(name))
            .map(str::to_owned)
            .collect();
        match self.looking_from(home) {
            Some(dir) => self.moved(
                home,
                &dir,
                leaves,
                (None, stands),
                super::builds::disk_only(home, self),
            ),
            None => leaves
                .into_iter()
                .map(|name| (name, Moved::default()))
                .collect(),
        }
    }
}

/// Takes back each pass in `report` that `look` finds moved, when anything of the run ran or it
/// `waited` with some of them in its hands.
pub(in crate::commands::run) fn check(
    loaded: &Loaded,
    (report, notes): (&mut Report, &mut Notes),
    waited: bool,
    look: impl FnOnce(Vec<String>) -> BTreeMap<String, Moved>,
) {
    let ran = |target: &session::TargetReport| target.reused.is_none();
    if !waited && report.steps.is_empty() && !report.targets.iter().any(ran) {
        return;
    }
    let leaves = |target: &session::TargetReport| -> Vec<String> {
        let found = target.reused_leaves();
        found.map(|(name, _)| name.to_owned()).collect()
    };
    let reused: Vec<String> = report.targets.iter().flat_map(leaves).collect();
    if reused.is_empty() {
        return;
    }
    let mut moved = look(reused);
    for change in moved.values_mut() {
        if change.by.is_none()
            && let Some(path) = &change.path
        {
            change.by = known_writer(loaded, report, path);
        }
    }
    for target in &mut report.targets {
        for leaf in leaves(target) {
            if let Some(moved) = moved.get(&leaf) {
                target.take_back(&leaf, refusal(&leaf, moved));
                if let Some(note) = notes.get_mut(&leaf) {
                    note.state = fastgate_cache::ordinary::VerdictState::Fresh;
                    note.why = "its files changed while the run's other checks ran".into();
                }
            }
        }
    }
}

/// Identifies which recipe, fresh target, or service in `report` declared `writes` matching `path`.
fn known_writer(loaded: &Loaded, report: &Report, path: &str) -> Option<String> {
    let matches = |patterns: &[Pattern]| {
        !patterns.is_empty()
            && Chosen::new(patterns, "writes", &mut Vec::new()).is_some_and(|set| set.holds(path))
    };
    for step in &report.steps {
        if let Some(block) = loaded.config.recipes.blocks.get(&step.name)
            && matches(&block.writes)
        {
            return Some(format!("recipe `{}`", step.name));
        }
    }
    let model = loaded.compiled.model();
    for target in report.targets.iter().filter(|t| t.reused.is_none()) {
        if let Some(declared) = model.targets.get(&target.name)
            && matches(&declared.rewrites)
        {
            return Some(format!("`{}`", target.name));
        }
    }
    for target in report.targets.iter().filter(|t| t.reused.is_none()) {
        let Some(run) = loaded.config.runs.get(&target.name) else {
            continue;
        };
        for svc_id in loaded.resource_closure(&run.resources) {
            let Some(svc) = loaded
                .project
                .resource
                .get(&svc_id)
                .and_then(|r| r.value.service.as_ref())
            else {
                continue;
            };
            let patterns: Vec<Pattern> = svc
                .writes
                .iter()
                .map(|w| Pattern::in_file(w.value.clone(), &loaded.root))
                .collect();
            if matches(&patterns) {
                return Some(format!("service `{}`", svc.name));
            }
        }
    }
    None
}

/// Describes what changed for one moved pass, including who wrote it when fastgate knows.
pub(in crate::commands::run) fn what_changed(moved: &Moved) -> String {
    let by = moved
        .by
        .as_deref()
        .map(|who| format!(" (written by {who})"))
        .unwrap_or_default();
    match &moved.path {
        Some(path) => format!("`{path}`, which its result depends on, changed{by}"),
        None if moved.protected => format!("1 protected input changed{by}"),
        None => format!("a file that its result depends on changed{by}"),
    }
}

/// Why `target` has no result, what changed, and what the next run does.
pub(in crate::commands) fn refusal(target: &str, moved: &Moved) -> Diagnostic {
    let what = what_changed(moved);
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
            "{}, and then {what} while the rest of the run went on. {next}{hint}",
            answered(target)
        ),
    )
}

/// How the refusal of `target` begins, by which a report tells whose it is.
pub(super) fn answered(target: &str) -> String {
    format!("`{target}` was answered from its last pass")
}

#[cfg(all(test, unix))]
mod tests {
    use super::{Stands, keyed_leaf, session};
    use fastgate_base::env::LEASE_ENV_NAMES;
    use fastgate_base::fs::claimed::Claimed as Folder;
    use fastgate_run::verdict_cache;
    use fastgate_run::{CaseId, CaseResult, CaseStatus, Reported, TargetStatus, verdict::Judged};
    use fastgate_workspace::config::{Find, LoadOptions, Run, load, test_project};
    use fastgate_workspace::git::Repo;
    use std::collections::BTreeMap;
    use std::fs;

    static NARROWED: BTreeMap<String, Run> = BTreeMap::new();

    const BOUNDARY: &str = "\
language: rust
paths: ['**']
lint: false
format: false
test:
  crate: { packages: [a] }
custom:
  capped: { type: test, run: ['true'], reads: [], parallel: true }
  own: { type: test, run: ['true'], reads: [], env: { CARGO_BUILD_JOBS: '3' } }
  files: { type: test, run: ['true', '{file}'], each: ['src/*.rs'], reads: [], parallel: true }
";

    /// So the coordinator can key a leaf without knowing the width its worker got.
    #[test]
    fn a_leaf_has_one_key_on_every_width() {
        let dir = tempfile::tempdir().expect("a folder");
        let root = dir.path().join("repo");
        fs::create_dir_all(root.join("src")).expect("the sources");
        test_project::write(&root, &[("boundaries/all.yaml", BOUNDARY)]);
        let manifest = "[package]\nname = 'a'\nversion = '0.1.0'\nedition = '2024'\n";
        fs::write(root.join("Cargo.toml"), manifest).expect("the manifest");
        let lock = "version = 4\n\n[[package]]\nname = \"a\"\nversion = \"0.1.0\"\n";
        fs::write(root.join("Cargo.lock"), lock).expect("the lock file");
        fs::write(root.join("src/lib.rs"), "").expect("the library");
        for words in [
            &["init", "-q"][..],
            &["add", "."],
            &["commit", "-qm", "one"],
        ] {
            fastgate_base::test_git::git(&root, words);
        }
        let loaded = load(&LoadOptions::files_only(Find::Upward(root))).expect("the project");
        let home = fastgate_store::Home::fixture(dir.path().join("home"));
        let project = fastgate_store::ProjectId::explicit("p").expect("an ID");
        let logs = Folder::claim(&dir.path().join("logs")).expect("the run's folder");
        let names: Vec<String> = loaded.config.runs.keys().cloned().collect();
        let repo = Repo::open(&loaded.root).expect("the checkout");
        crate::languages::of_project((&loaded, &home, &project), None, |languages| {
            let decisions = || {
                let scope = verdict_cache::Scope {
                    loaded: &loaded,
                    scoped: &NARROWED,
                    filters: Default::default(),
                    home: &home,
                    project: &project,
                    run_id: "1-1",
                    dir: &logs,
                    languages,
                    shadow: false,
                    repo: repo.clone(),
                };
                let reload = Box::new(|| Some(loaded.options.clone()));
                verdict_cache::Run::new(scope, reload).expect("the store")
            };
            let place = (loaded.root.as_path(), &loaded.config, languages);
            let on = |width: u32| -> Vec<_> {
                let lease = LEASE_ENV_NAMES.map(|name| (name.to_owned(), width.to_string()));
                let leaf = |name: &String| keyed_leaf(name, (&lease, Stands::Inside), place);
                names.iter().map(|name| leaf(name).expect(name)).collect()
            };
            let mut first = decisions();
            let one = first.decide_leaves(&on(1));
            assert!(one.reused.is_empty(), "nothing is stored yet");
            for name in names.iter().filter(|name| *name != "all.crate") {
                first.mark(name, verdict_cache::Mark::Start);
            }
            let targets = names
                .iter()
                .filter(|name| *name != "all.crate")
                .map(|name| {
                    let mut result = CaseResult::new(CaseId(name.clone()), Reported::Passed, None);
                    result.retries = Some(0);
                    let case = Judged {
                        case_key: None,
                        result,
                        status: CaseStatus::Passed,
                        why: None,
                    };
                    let log = logs.path().join(name);
                    let passed = TargetStatus::Passed;
                    session::TargetReport {
                        cases: vec![case],
                        ..session::TargetReport::unmeasured(name, passed, log, "fixture")
                    }
                });
            let report = super::super::look::reused_run(targets.collect());
            let stored = first.finish(&report, Ok(()));
            let seven = decisions().decide_leaves(&on(7));
            // The files and what the runner says of its tools, which a Rust target adds to.
            assert_eq!(one.snapshots, seven.snapshots);
            assert_eq!(seven.snapshots.len(), names.len(), "each has a key");
            let reused: Vec<_> = seven.reused.keys().collect();
            assert_eq!(
                reused,
                ["all.capped", "all.files", "all.own"],
                "{:?}",
                stored.notes
            );
        });
    }
}
