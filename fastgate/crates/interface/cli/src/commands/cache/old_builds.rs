//! The old versions of crates in Cargo's folders for incremental builds: the cleanup that follows a
//! run, and what `fastgate cache` shows and removes of them.

use crate::frame::spec::Ctx;
use fastgate_base::format;
use fastgate_lang_rust::builds::lane::Lanes;
use fastgate_lang_rust::builds::old::{self, Cleaned, Folder, Rule, Size};
use fastgate_store::{Area, CacheShare, Home, ProjectId};
use fastgate_workspace::config::keys::global::RetentionSection;
use fastgate_workspace::config::{Config, Find, LoadOptions, Loaded, Run, RunKind, load_global};
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How long a command that gave its answer goes on for a cleanup. The next one does the rest.
const AFTER_AN_ANSWER: Duration = Duration::from_secs(2);

/// What to clean after a run's answer, once the run gave back its share of the machine.
#[derive(Debug)]
pub(crate) struct AfterAnswer {
    home: Home,
    project: ProjectId,
    pass_limit: u64,
    root: PathBuf,
    runs: Vec<Run>,
    lanes: PathBuf,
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
        let lanes = home.path(Area::Cache).join(project.folder_name());
        let _ = place.set(Self {
            home: home.clone(),
            project: project.clone(),
            pass_limit: loaded.project.retention.max_pass_bytes,
            root: loaded.root.clone(),
            runs: runs.into_iter().cloned().collect(),
            lanes: lanes.join(CacheShare::Lanes.name()),
        });
    }

    /// Removes old temporary projects once a day, cleans each folder that was not cleaned today, and
    /// says on stderr what went, unless `quiet`.
    /// Whatever goes wrong here is for the next time, because the answer is out.
    pub(crate) fn clean(self, quiet: bool) {
        crate::commands::vulnerabilities::start_refresh(&self.home);
        let _ =
            fastgate_cache::maintenance::trim_passes(&self.home, &self.project, self.pass_limit);
        temporary_projects(&self.home, quiet);
        if self.runs.is_empty() {
            return;
        }
        let until = Instant::now() + AFTER_AN_ANSWER;
        let mut folders = old::of_checkout(&self.root, &self.runs);
        folders.extend(old::of_lanes(&Lanes::at(self.lanes)));
        folders.retain(Folder::due);
        if folders.is_empty() {
            return;
        }
        let set = load_global(self.home.root()).ok();
        let Some(rule) = set.and_then(|it| automatic(&it.global.retention)) else {
            return;
        };
        for folder in folders {
            let cleaned = folder.clean(Some(until), rule);
            if !quiet && cleaned.versions > 0 {
                let _ = writeln!(io::stderr().lock(), "fastgate: {}", removed(&cleaned));
            }
        }
    }
}

fn temporary_projects(home: &Home, quiet: bool) {
    let now = i64::try_from(fastgate_base::time::now_ms()).unwrap_or(0);
    let swept = fastgate_projects::sweep(home, now, Instant::now() + AFTER_AN_ANSWER);
    if quiet {
        return;
    }
    let mut err = io::stderr().lock();
    if !swept.removed.is_empty() {
        let rest = match swept.more {
            true => ". The first run of another day goes on",
            false => "",
        };
        let _ = writeln!(
            err,
            "fastgate: removed what was kept of temporary projects that last ran over a week ago: {}{rest}",
            swept.removed.join(", ")
        );
    }
    if !swept.failed.is_empty() {
        let _ = writeln!(
            err,
            "fastgate: could not remove what was kept of old temporary projects, and the first run \
             of another day tries again: {}",
            swept.failed.join("; ")
        );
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
    let rest = if cleaned.unfinished {
        ". The next run removes the rest"
    } else {
        ""
    };
    format!(
        "removed {} of old incremental Rust builds in {}{rest}",
        format::bytes(cleaned.bytes),
        cleaned.folder,
    )
}

/// Adds to `cache status` what the checkout around the current folder and the projects' `lanes` hold.
pub(super) fn status(
    text: &mut String,
    lanes: impl Iterator<Item = Lanes>,
    rule: Rule,
) -> Vec<Size> {
    let folders = here()
        .into_iter()
        .chain(lanes.flat_map(|it| old::of_lanes(&it)));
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
