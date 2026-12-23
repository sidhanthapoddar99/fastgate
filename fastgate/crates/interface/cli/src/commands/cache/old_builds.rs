//! The build folders in fastgate's home, and the old versions of crates in Cargo's folders for
//! incremental builds: the cleanup that follows an answer, and what `fastgate cache` shows and
//! removes of them.

use crate::frame::spec::Ctx;
use fastgate_base::format;
use fastgate_base::fs::flock::{FileLock, open_lock_file};
use fastgate_base::fs::upkeep::{self, How};
use fastgate_base::time::now_ms;
use fastgate_diag::Diagnostic;
use fastgate_exec::scratch::Scratch;
use fastgate_lang_cmake::folders as cmake;
use fastgate_lang_rust::builds::lane::Lanes;
use fastgate_lang_rust::builds::old::{self, Cleaned, Folder, Rule, Size};
use fastgate_lint::run::folders as lint;
use fastgate_queue::{Queue, disk};
use fastgate_store::{Area, CacheShare, Home, ProjectId};
use fastgate_workspace::config::keys::global::RetentionSection;
use fastgate_workspace::config::{Config, Find, LoadOptions, Loaded, Run, RunKind, load_global};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// How long a command that gave its answer goes on for a cleanup. The next one does the rest.
const AFTER_AN_ANSWER: Duration = Duration::from_secs(2);
/// The file among the projects' caches that says when every project was cleaned to the end, in
/// milliseconds of Unix time. Who cleans them holds it.
const CLEANED: &str = ".builds-cleaned";
const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// What to clean after a run's answer, once the run gave back its share of the machine.
#[derive(Debug)]
pub(crate) struct AfterAnswer {
    home: Home,
    project: ProjectId,
    pass_limit: u64,
    root: PathBuf,
    runs: Vec<Run>,
    /// What went already, to make room for the run.
    made_room: OnceLock<Vec<String>>,
}

impl AfterAnswer {
    /// The starter leaves the project pass limit and any Cargo cleanup with the frame.
    /// A worker leaves none, because its starter gives the answer.
    pub(crate) fn leave(
        ctx: &Ctx<'_>,
        loaded: &Loaded,
        targets: &[String],
        (home, project): (&Home, &ProjectId),
    ) {
        let Some(place) = ctx.after_answer else {
            return;
        };
        let runs = cargo_runs(&loaded.config, targets);
        let _ = place.set(Self {
            home: home.clone(),
            project: project.clone(),
            pass_limit: loaded.project.retention.max_pass_bytes,
            root: loaded.root.clone(),
            runs: runs.into_iter().cloned().collect(),
            made_room: OnceLock::new(),
        });
    }

    /// Cleans what was not cleaned today, and says on stderr what went, unless `quiet`. Whatever
    /// goes wrong here is for the next time, because the answer is out.
    pub(crate) fn clean(mut self, quiet: bool) {
        crate::commands::vulnerabilities::start_refresh(&self.home);
        let _ =
            fastgate_cache::maintenance::trim_passes(&self.home, &self.project, self.pass_limit);
        let mut said = self.made_room.take().unwrap_or_default();
        said.extend(self.sweep(How::Until(Instant::now() + AFTER_AN_ANSWER)));
        if !quiet {
            for line in said {
                let _ = writeln!(io::stderr().lock(), "fastgate: {line}");
            }
        }
    }

    /// Removes the build folders of every project that nobody needs, and the old versions in the
    /// checkout and in its project's builds, and gives a line for each thing that went. Each has its
    /// day, except that a cleanup of the whole goes through every project at any time.
    fn sweep(&self, how: How) -> Vec<String> {
        let cache = self.home.path(Area::Cache);
        let mut old = old::of_checkout(&self.root, &self.runs);
        old.extend(Builds::at(&cache.join(self.project.folder_name())).cargo());
        old.retain(Folder::due);
        let cleaned = cache.join(CLEANED);
        let due = how.until().is_none() || is_due(&cleaned);
        if !due && old.is_empty() {
            return Vec::new();
        }
        let set = load_global(self.home.root()).ok();
        let Some(rule) = set.and_then(|it| automatic(&it.global.retention)) else {
            return Vec::new();
        };
        let mut said = Vec::new();
        if due && let Some(lock) = lock(&cleaned, how) {
            said.extend(every_project(&cache, &lock, rule, how));
        }
        said.extend(old_versions(old, how.until(), rule));
        said
    }
}

/// Frees space for a run on `queue` that a disk below its floor would stop: what killed runs left
/// goes, and what the cleanup after the answer would remove.
pub(crate) fn make_room(
    ctx: &Ctx<'_>,
    (queue, worktree): (&Queue, &Path),
    warnings: &mut Vec<Diagnostic>,
) -> fastgate_diag::Result<()> {
    let policy = queue.disk_policy(worktree)?;
    if policy.is_some_and(|policy| disk::needs_reclamation(&policy)) {
        Scratch::sweep_only(warnings);
        if let Some(after) = ctx.after_answer.and_then(OnceLock::get) {
            let _ = after.made_room.set(after.sweep(How::Whole));
        }
    }
    Ok(())
}

/// Whether a day is over since the time in the file `cleaned`.
fn is_due(cleaned: &Path) -> bool {
    let at = std::fs::read_to_string(cleaned).ok();
    let at: Option<u64> = at.and_then(|at| at.parse().ok());
    at.is_none_or(|at| now_ms().abs_diff(at) >= DAY_MS)
}

/// The hold on the file `cleaned`. One that has no end waits for another process's cleanup, because
/// that may free enough. Else the other one does it for this process too.
fn lock(cleaned: &Path, how: How) -> Option<FileLock> {
    let file = open_lock_file(cleaned).ok()?;
    match how.until() {
        None => FileLock::exclusive(file).ok(),
        Some(_) => FileLock::try_exclusive(file).ok(),
    }
}

/// Removes the build folders in the projects' `cache` that nobody needs, and says how many went.
fn every_project(cache: &Path, cleaned: &FileLock, rule: Rule, how: How) -> Option<String> {
    let mut all = upkeep::Pruned::default();
    let mut shared = Vec::new();
    for project in upkeep::folders(cache) {
        let of = Builds::at(&project);
        all.add(of.lanes.clean(&upkeep::Rule::OWNED, how));
        let (folders, compiles) = cmake::clean(&of.cmake, how);
        all.add(folders);
        shared.extend(compiles.map(|it| it.bytes));
        all.add(lint::clean(&of.lint, rule.after_days, how));
    }
    if !all.unfinished {
        let mut file = cleaned.file();
        let emptied = file.set_len(0);
        let _ = emptied.and_then(|()| file.write_all(now_ms().to_string().as_bytes()));
    }
    let bytes = all.folders.iter().map(|folder| folder.bytes);
    let bytes = bytes.chain(shared.iter().copied()).sum();
    let folders = match all.folders.len() + shared.len() {
        0 => return None,
        1 => "1 build folder that nobody needs".to_owned(),
        count => format!("{count} build folders that nobody needs"),
    };
    let rest = rest(all.unfinished);
    Some(format!(
        "removed {folders} ({}){rest}",
        format::bytes(bytes)
    ))
}

/// Cleans `folders` of old versions, and gives a line for each where some went.
fn old_versions(folders: Vec<Folder>, until: Option<Instant>, rule: Rule) -> Vec<String> {
    let cleaned = folders.iter().map(|it| it.clean(until, rule));
    let some = cleaned.filter(|cleaned| cleaned.versions > 0);
    some.map(|cleaned| removed(&cleaned)).collect()
}

/// Where the builds of one project are in its `cache`.
pub(super) struct Builds {
    pub(super) lanes: Lanes,
    pub(super) cmake: PathBuf,
    pub(super) lint: PathBuf,
}

impl Builds {
    pub(super) fn at(cache: &Path) -> Self {
        let share = |share: CacheShare| cache.join(share.name());
        Self {
            lanes: Lanes::at(share(CacheShare::Lanes)),
            cmake: share(CacheShare::Cmake),
            lint: share(CacheShare::Lint),
        }
    }

    /// Cargo's folders among them.
    fn cargo(&self) -> Vec<Folder> {
        [old::of_lanes(&self.lanes), old::of_lints(&self.lint)].concat()
    }
}

/// The runs of `targets` and of their parts that build with Cargo.
pub(crate) fn cargo_runs<'a>(config: &'a Config, targets: &[String]) -> Vec<&'a Run> {
    let runs = targets.iter().filter_map(|name| config.runs.get(name));
    runs.flat_map(|run| match &run.kind {
        RunKind::Parts(parts) => cargo_runs(config, parts),
        _ => vec![run],
    })
    .filter(|run| fastgate_lang_rust::builds::native(run))
    .collect()
}

/// The automatic cleanup's rule from the global settings, or `None` when it is off.
fn automatic(retention: &RetentionSection) -> Option<Rule> {
    (retention.old_builds_after_days > 0).then_some(Rule {
        after_days: retention.old_builds_after_days,
        keep: retention.old_builds_keep,
    })
}

/// The rule `cache status` and `cache prune` follow: the settings', and the default age when the
/// automatic cleanup is off, because a person who asks for a prune wants one.
pub(super) fn by_hand(retention: &RetentionSection) -> Rule {
    automatic(retention).unwrap_or(Rule {
        after_days: RetentionSection::default().old_builds_after_days,
        keep: retention.old_builds_keep,
    })
}

/// Cargo's build folders in the checkout around the current folder: those of its project's targets,
/// and those of the Cargo workspace there.
fn here() -> Vec<Folder> {
    let Ok(dir) = std::env::current_dir() else {
        return Vec::new();
    };
    let mut folders = old::around(&dir);
    let options = LoadOptions::files_only(Find::Upward(dir));
    if let Ok(loaded) = fastgate_workspace::config::load(&options) {
        let all: Vec<String> = loaded.config.runs.keys().cloned().collect();
        let runs = cargo_runs(&loaded.config, &all);
        let mut of_project = old::of_checkout(&loaded.root, runs);
        of_project.retain(|folder| !folders.contains(folder));
        folders.extend(of_project);
    }
    folders
}

/// `removed 3.1 GiB of old incremental Rust builds in /home/me/project/target`.
fn removed(cleaned: &Cleaned) -> String {
    format!(
        "removed {} of old incremental Rust builds in {}{}",
        format::bytes(cleaned.bytes),
        cleaned.folder,
        rest(cleaned.unfinished),
    )
}

fn rest(unfinished: bool) -> &'static str {
    match unfinished {
        true => ". The next run removes the rest",
        false => "",
    }
}

/// Adds to `cache status` what the checkout around the current folder and the projects' `builds`
/// hold.
pub(super) fn status(text: &mut String, builds: &[Builds], rule: Rule) -> Vec<Size> {
    let folders = here()
        .into_iter()
        .chain(builds.iter().flat_map(Builds::cargo));
    let mut sizes: Vec<Size> = folders.map(|folder| folder.size(rule)).collect();
    sizes.retain(|size| size.bytes + size.old_bytes > 0);
    text.extend(sizes.iter().map(|size| line(size) + "\n"));
    sizes
}

/// Removes the old versions in the checkout around the current folder, or without `apply` only says
/// what would go. A lane's go with the lane.
pub(super) fn prune(text: &mut String, apply: bool, rule: Rule) -> Vec<Cleaned> {
    let mut all = Vec::new();
    for folder in here() {
        let cleaned = if apply {
            folder.clean(None, rule)
        } else {
            let size = folder.size(rule);
            Cleaned {
                folder: size.folder,
                bytes: size.old_bytes,
                versions: size.old_versions,
                ..Cleaned::default()
            }
        };
        if cleaned.versions > 0 {
            let did = if apply { "Removed" } else { "Would remove" };
            let (count, bytes) = (cleaned.versions, cleaned.bytes);
            let folder = &cleaned.folder;
            *text += &format!(
                "{did} {count} old versions of incremental Rust builds in {folder} ({bytes} bytes).\n"
            );
        }
        if cleaned.busy {
            let folder = &cleaned.folder;
            *text += &format!("Kept old Rust builds in {folder}, because a build uses it.\n");
        }
        all.push(cleaned);
    }
    all.retain(|it| it.versions > 0 || it.busy || !it.failed.is_empty());
    all
}

/// `incremental Rust builds in /home/me/project/target — 2147483648 bytes, 1073741824 of them old`.
fn line(size: &Size) -> String {
    let Size {
        folder,
        bytes,
        old_bytes,
        ..
    } = size;
    format!("incremental Rust builds in {folder} — {bytes} bytes, {old_bytes} of them old")
}
