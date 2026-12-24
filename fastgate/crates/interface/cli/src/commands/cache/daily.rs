//! The one look a day, after an answer, at what fastgate keeps and nobody needs: old temporary
//! projects, run graphs that nobody needs or that hold far too much, the build folders of every
//! project, and the old versions of crates that Cargo keeps.
//! One small file says when that was, and a command that finds a look done today does nothing more.
//! A look that could not say so would come again after every answer, so without that file is none.

use super::old_builds::{Builds, automatic, cargo_runs, removed, rest};
use crate::frame::spec::Ctx;
use fastgate_base::format;
use fastgate_base::fs::atomic;
use fastgate_base::fs::flock::{FileLock, open_lock_file};
use fastgate_base::fs::upkeep::{self, DAY_MS, How, Look, Notes, Pruned};
use fastgate_base::time::now_ms;
use fastgate_diag::Diagnostic;
use fastgate_exec::scratch::Scratch;
use fastgate_lang_rust::builds::old::{self, Folder, Rule};
use fastgate_projects::Swept;
use fastgate_queue::{Queue, disk};
use fastgate_schedule::model::DiskPolicy;
use fastgate_store::{Area, Home, ProjectId, entry_dir};
use fastgate_workspace::config::{Loaded, Run, load_global};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// How long a command that gave its answer goes on for the look. The next one does the rest.
const AFTER_AN_ANSWER: Duration = Duration::from_secs(2);
/// How long it may go on for a fold of the project's run graph. That comes once for each megabyte
/// that the runs wrote, and one that is broken off begins from the start the next time.
const FOLDING: Duration = Duration::from_secs(10);
/// The file in [`Area::Cleanup`] that holds a [`Day`].
const LAST_LOOK: &str = "last-look.json";
/// The lock of who looks. A file of its own, because each write puts a new file at [`LAST_LOOK`].
const LOCK: &str = "lock";

/// The last look.
#[derive(Default, Serialize, Deserialize)]
struct Day {
    /// When it came to its end, in milliseconds of Unix time.
    at: u64,
    /// The checkouts whose old versions were cleaned since, as [`name`] gives them.
    checkouts: BTreeSet<String>,
    /// What it saw of each build folder.
    folders: Notes,
}

impl Day {
    /// One that cannot be read says that nobody looked yet.
    fn read(home: &Home) -> Self {
        let kept = std::fs::read(home.path(Area::Cleanup).join(LAST_LOOK)).ok();
        let kept = kept.and_then(|kept| serde_json::from_slice(&kept).ok());
        kept.unwrap_or_default()
    }

    fn is_over(&self) -> bool {
        now_ms().abs_diff(self.at) >= DAY_MS
    }
}

/// The checkout at `root` among those that a look cleaned. Two paths that are no text can get one
/// name, and then one of them waits for another day.
fn name(root: &Path) -> String {
    root.to_string_lossy().into_owned()
}

/// The last look, held against every other command that looks.
pub(super) struct Turn {
    _lock: FileLock,
    path: PathBuf,
    day: Day,
}

impl Turn {
    /// `None` when nothing can be locked, or when another command has it and this one does not
    /// `wait` for that one's end.
    pub(super) fn take(home: &Home, wait: bool) -> Option<Self> {
        let dir = home.path(Area::Cleanup);
        // A home that an older fastgate made has no such folder.
        let _made = entry_dir(&dir).ok()?;
        let file = open_lock_file(&dir.join(LOCK)).ok()?;
        let lock = match wait {
            true => FileLock::exclusive(file).ok()?,
            false => FileLock::try_exclusive(file).ok()?,
        };
        Some(Self {
            _lock: lock,
            path: dir.join(LAST_LOOK),
            day: Day::read(home),
        })
    }

    pub(super) fn notes(&mut self) -> Notes {
        std::mem::take(&mut self.day.folders)
    }

    /// Keeps what a look saw of the build folders.
    pub(super) fn keep(mut self, look: Look) {
        self.day.folders = look.into_notes();
        self.write();
    }

    /// Writes the note whole and says whether that worked. The one before stays when it did not.
    fn write(&self) -> bool {
        let text = serde_json::to_vec(&self.day);
        text.is_ok_and(|text| atomic::write_unflushed(&self.path, &text).is_ok())
    }
}

/// The notes of the last look, for a command that changes nothing.
pub(super) fn notes(home: &Home) -> Notes {
    Day::read(home).folders
}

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
        // The runs told the project's run graph more than it can take in at every start.
        fastgate_projects::fold_graphs(&self.home, &self.project, Instant::now() + FOLDING);
        said.extend(self.look());
        if !quiet {
            for line in said {
                let _ = writeln!(io::stderr().lock(), "fastgate: {line}");
            }
        }
    }

    /// The look of the day, when it is due, with a line for each thing that went.
    fn look(&self) -> Vec<String> {
        let day = Day::read(&self.home);
        if !day.is_over() && !self.is_new(&day) {
            return Vec::new();
        }
        // Another command that looks now does it for this one too.
        let Some(mut turn) = Turn::take(&self.home, false) else {
            return Vec::new();
        };
        if !turn.write() {
            return Vec::new();
        }
        let (every, here) = (turn.day.is_over(), self.is_new(&turn.day));
        let until = Instant::now() + AFTER_AN_ANSWER;
        let (mut said, mut ended) = (Vec::new(), true);
        if every {
            ended = !old_projects(&self.home, until, &mut said);
        }
        let (rule, how) = (self.rule(), How::Until(until));
        if let Some(rule) = rule.filter(|_| every) {
            let cache = self.home.path(Area::Cache);
            ended &= every_project(&cache, &mut turn, rule, how, &mut said);
        }
        if every && ended {
            turn.day.checkouts.clear();
        }
        if (every || here) && rule.is_none_or(|rule| self.own_versions(rule, how, &mut said)) {
            turn.day.checkouts.insert(name(&self.root));
        }
        if every && ended {
            turn.day.at = now_ms();
        }
        turn.write();
        said
    }

    /// Whether a run here builds with Cargo, and nobody cleaned this checkout since the last look.
    fn is_new(&self, day: &Day) -> bool {
        !self.runs.is_empty() && !day.checkouts.contains(&name(&self.root))
    }

    /// The rule of the global settings, or `None` when they turn the cleanup of builds off.
    fn rule(&self) -> Option<Rule> {
        automatic(&load_global(self.home.root()).ok()?.global.retention)
    }

    /// Removes every build that nobody needs, at any time of the day, and waits for a look that
    /// another command has begun, because that may free enough. While the disk of the home is still
    /// `low`, lanes go as well that only spare the runs a wait.
    fn make_room(&self, low: &dyn Fn() -> bool) -> Vec<String> {
        let (cache, mut said) = (self.home.path(Area::Cache), Vec::new());
        if let Some(rule) = self.rule()
            && let Some(mut turn) = Turn::take(&self.home, true)
        {
            every_project(&cache, &mut turn, rule, How::Whole, &mut said);
            turn.write();
            self.own_versions(rule, How::Whole, &mut said);
            said.extend(spare_lanes(&cache, low));
        }
        said
    }

    /// Removes the old versions in the checkout, and says whether that came to its end.
    fn own_versions(&self, rule: Rule, how: How, said: &mut Vec<String>) -> bool {
        let mut ended = true;
        let folders = old::of_checkout(&self.root, &self.runs);
        for folder in folders.iter().filter(|folder| folder.due()) {
            let cleaned = folder.clean(how.until(), rule);
            ended &= !cleaned.unfinished && !cleaned.busy;
            if cleaned.versions > 0 {
                said.push(removed(&cleaned));
            }
        }
        ended
    }
}

/// Frees space for a run on `queue` that a disk below its floor would stop: what killed runs left
/// goes, every build that nobody needs, and then each project's build lanes but one. Gives the disks
/// as they are then.
pub(crate) fn make_room(
    ctx: &Ctx<'_>,
    (queue, worktree): (&Queue, &Path),
    warnings: &mut Vec<Diagnostic>,
) -> fastgate_diag::Result<Option<DiskPolicy>> {
    let Some(policy) = queue.disk_policy(worktree)? else {
        return Ok(None);
    };
    if !disk::needs_reclamation(&policy) {
        return Ok(Some(policy));
    }
    Scratch::sweep_only(warnings);
    if let Some(after) = ctx.after_answer.and_then(OnceLock::get) {
        let cache = after.home.path(Area::Cache);
        // A disk that cannot be read is not known to be full, so it takes no lane away.
        let full = || queue.disk_takes(&cache, 0) == Some(false);
        let low = || disk::needs_reclamation(&policy) && full();
        let _ = after.made_room.set(after.make_room(&low));
    }
    queue.disk_policy(worktree)
}

/// Removes the builds in the projects' `cache` that nobody needs, and says whether that came to its
/// end.
fn every_project(
    cache: &Path,
    turn: &mut Turn,
    rule: Rule,
    how: How,
    said: &mut Vec<String>,
) -> bool {
    let mut look = Look::new(cache, how, turn.notes(), now_ms());
    let (mut all, mut shared) = (Pruned::default(), Vec::new());
    let projects = upkeep::folders(cache);
    for project in &projects {
        if how.is_over() {
            all.unfinished = true;
            break;
        }
        let gone = Builds::at(project).clean(&upkeep::Rule::OWNED, &mut look);
        for pruned in [gone.lanes, gone.cmake, gone.lint] {
            all.add(pruned);
        }
        shared.extend(gone.shared.map(|it| it.bytes));
    }
    turn.day.folders = look.into_notes();
    said.extend(folders_line(&all, &shared));
    let folders = projects.iter().flat_map(|it| Builds::at(it).cargo());
    !all.unfinished && old_versions(folders, rule, how, said)
}

/// Removes build lanes until the disk is no longer `low`, the one unused longest first. Each project
/// keeps the one that it used last, so its runs wait for each other again instead of not starting.
fn spare_lanes(cache: &Path, low: &dyn Fn() -> bool) -> Option<String> {
    let projects = upkeep::folders(cache);
    let spare = projects.iter().flat_map(|it| Builds::at(it).lanes.spare());
    let mut spare: Vec<_> = spare.collect();
    spare.sort();
    let mut look = Look::new(cache, How::Whole, Notes::default(), now_ms());
    let rule = upkeep::Rule {
        all: true,
        ..upkeep::Rule::OWNED
    };
    let mut gone = Pruned::default();
    for (_, lane) in spare {
        if !low() {
            break;
        }
        gone.add(upkeep::clean(vec![lane], &rule, &mut look));
    }
    let count = gone.folders.len();
    let bytes = format::bytes(gone.folders.iter().map(|folder| folder.bytes).sum());
    let lanes = if count == 1 { "lane" } else { "lanes" };
    (count > 0).then(|| {
        format!("removed {count} build {lanes} ({bytes}) of projects with several, because the disk has too little space left")
    })
}

/// `removed 2 build folders that nobody needs (3.1 GiB)`, or `None` when nothing went.
fn folders_line(all: &Pruned, shared: &[u64]) -> Option<String> {
    let bytes = all.folders.iter().map(|folder| folder.bytes);
    let bytes = all.of_parts + bytes.chain(shared.iter().copied()).sum::<u64>();
    let folders = match all.folders.len() + shared.len() {
        0 if bytes == 0 => return None,
        0 => "a part of a build folder that nobody needs".to_owned(),
        1 => "1 build folder that nobody needs".to_owned(),
        count => format!("{count} build folders that nobody needs"),
    };
    let (bytes, rest) = (format::bytes(bytes), rest(all.unfinished));
    Some(format!("removed {folders} ({bytes}){rest}"))
}

/// Removes the old versions in Cargo's `folders` in the home, and says whether that came to its end.
/// A folder that a build has waits for another day.
fn old_versions(
    folders: impl Iterator<Item = Folder>,
    rule: Rule,
    how: How,
    said: &mut Vec<String>,
) -> bool {
    let (mut bytes, mut versions, mut ended) = (0, 0, true);
    for folder in folders {
        if how.is_over() {
            ended = false;
            break;
        }
        if !folder.due() {
            continue;
        }
        let cleaned = folder.clean(how.until(), rule);
        bytes += cleaned.bytes;
        versions += cleaned.versions;
        ended &= !cleaned.unfinished;
    }
    if versions > 0 {
        let (bytes, rest) = (format::bytes(bytes), rest(!ended));
        said.push(format!(
            "removed {bytes} of old incremental Rust builds in fastgate's home{rest}"
        ));
    }
    ended
}

/// Removes old temporary projects and run graphs that nobody needs, begins run graphs anew that hold
/// far too much, and says whether the time was up before all that nobody needs was gone.
fn old_projects(home: &Home, until: Instant, said: &mut Vec<String>) -> bool {
    let now = i64::try_from(now_ms()).unwrap_or(0);
    let swept = fastgate_projects::sweep(home, now, until);
    said.extend(said_of(&swept));
    swept.more
}

/// One line for each kind of thing that the sweep did.
fn said_of(swept: &Swept) -> Vec<String> {
    let mut said = Vec::new();
    if !swept.removed.is_empty() {
        said.push(format!(
            "removed what was kept of temporary projects that last ran over a week ago: {}{}",
            swept.removed.join(", "),
            rest(swept.more)
        ));
    }
    let graphs = |count| match count {
        1 => "1 run graph".to_owned(),
        count => format!("{count} run graphs"),
    };
    if swept.anew > 0 {
        said.push(format!(
            "began {} anew that took over 100 times the room of the newest results",
            graphs(swept.anew)
        ));
    }
    if swept.graphs > 0 {
        let graphs = graphs(swept.graphs);
        said.push(format!(
            "removed {graphs} that nothing used for 90 days, or for a week where the repository is \
             gone{}",
            rest(swept.more)
        ));
    }
    if !swept.failed.is_empty() {
        said.push(format!(
            "could not remove what was kept of old temporary projects or a run graph that nobody \
             needs, and the first run of another day tries again: {}",
            swept.failed.join("; ")
        ));
    }
    said
}

#[cfg(all(test, unix))]
mod tests;
