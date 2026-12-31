//! The one look a day, after an answer, at what fastgate keeps and nobody needs: test databases that
//! an older fastgate left running, the build folders of every project and the old versions of crates
//! that Cargo keeps, old temporary projects, run graphs that nobody needs or that hold far too much,
//! and the passes, logs and history that are too old.
//! What takes the most memory or room comes first, and what one answer has no time for is for the
//! next. One small file says when that was, and a command that finds a look done today does nothing
//! more. A look that could not say so would come again after every answer, so without that file is
//! none.

use super::old_builds::{Builds, automatic, cargo_runs, removed, rest};
use super::{by_days, old_servers};
use crate::frame::spec::Ctx;
use fastgate_analytics::insights::Configured;
use fastgate_base::format;
use fastgate_base::fs::atomic;
use fastgate_base::fs::flock::{FileLock, open_lock_file};
use fastgate_base::fs::upkeep::{self, DAY_MS, How, Look, Notes, Pruned};
use fastgate_base::time::{now_ms, unix_ms};
use fastgate_diag::Diagnostic;
use fastgate_exec::scratch::Scratch;
use fastgate_lang_rust::builds::old::{self, Folder, Rule};
use fastgate_projects::Swept;
use fastgate_queue::{Queue, disk};
use fastgate_schedule::model::DiskPolicy;
use fastgate_store::{Area, Home, ProjectId, entry_dir};
use fastgate_workspace::config::keys::global::RetentionSection;
use fastgate_workspace::config::{Loaded, Run, load_global};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// How long a command that gave its answer goes on for the look. The next one does the rest.
const AFTER_AN_ANSWER: Duration = Duration::from_secs(2);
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
    #[serde(default)]
    sizes: BTreeMap<String, Checked>,
}

/// A checkout can fill in hours, but a warm run should only read the existing day note.
#[derive(Default, Serialize, Deserialize)]
struct Checked {
    at: u64,
    warned: u64,
    measured: u64,
}

impl Checked {
    fn due(&self) -> bool {
        now_ms().abs_diff(self.at) >= 15 * 60 * 1000
    }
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
    last_look(home).1
}

pub(crate) fn last_look(home: &Home) -> (Option<u64>, Notes) {
    let day = Day::read(home);
    ((day.at != 0).then_some(day.at), day.folders)
}

/// What to do after a run's answer, once the run gave back its share of the machine.
#[derive(Debug)]
pub(crate) struct AfterAnswer {
    home: Home,
    project: ProjectId,
    root: PathBuf,
    runs: Vec<Run>,
    /// What went already, to make room for the run.
    made_room: OnceLock<Vec<String>>,
    /// What the config says to the suggestions, when a person reads them after the answer.
    advice: Option<Configured>,
}

impl AfterAnswer {
    /// The starter leaves the limit of the passes and any Cargo cleanup with the frame.
    /// A worker leaves none, because its starter gives the answer.
    pub(crate) fn leave(
        ctx: &Ctx<'_>,
        loaded: &Loaded,
        targets: &[String],
        (home, project): (&Home, &ProjectId),
        advice: Option<Configured>,
    ) {
        let Some(place) = ctx.after_answer else {
            return;
        };
        let runs = cargo_runs(&loaded.config, targets);
        let _ = place.set(Self {
            home: home.clone(),
            project: project.clone(),
            root: loaded.root.clone(),
            runs: runs.into_iter().cloned().collect(),
            made_room: OnceLock::new(),
            advice,
        });
    }

    /// Shows a person the new suggestions, then cleans what was not cleaned today and says on stderr
    /// what went, unless `quiet`. Whatever goes wrong here is for the next time, because the answer
    /// is out.
    pub(crate) fn clean(mut self, quiet: bool) {
        if let Some(configured) = self.advice.take() {
            let advice = crate::commands::insights::after(&self.home, &self.project, configured);
            let _ = write!(io::stdout().lock(), "{advice}");
        }
        crate::commands::vulnerabilities::start_refresh(&self.home);
        let mut said = self.made_room.take().unwrap_or_default();
        // The runs told the project's run graph more than it can take in at every start.
        fastgate_projects::fold_graphs(&self.home, &self.project);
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
        if !day.is_over() && !self.is_new(&day) && !self.size_due(&day) {
            return Vec::new();
        }
        let Some(set) = self.settings() else {
            return Vec::new();
        };
        // Another command that looks now does it for this one too.
        let Some(mut turn) = Turn::take(&self.home, false) else {
            return Vec::new();
        };
        if !turn.write() {
            return Vec::new();
        }
        let (every, here) = (turn.day.is_over(), self.is_new(&turn.day));
        let until = Instant::now() + AFTER_AN_ANSWER;
        let mut said = Vec::new();
        let ended = every && whole_home(&self.home, &mut turn, &set, until, &mut said);
        if ended {
            turn.day.checkouts.clear();
            turn.day.sizes.retain(|_, check| now_ms().abs_diff(check.at) < DAY_MS);
        }
        self.checkout(&mut turn.day, every || here, &set, until, &mut said);
        if ended {
            turn.day.at = now_ms();
        }
        turn.write();
        said
    }

    fn checkout(&self, day: &mut Day, daily: bool, set: &RetentionSection, until: Instant, said: &mut Vec<String>) {
        let measure = self.size_due(day);
        if self.runs.is_empty() || (!daily && !measure) {
            return;
        }
        let folders = old::of_checkout(&self.root, &self.runs);
        if daily && automatic(set).is_none_or(|rule| own_versions(&folders, rule, How::Until(until), said)) {
            day.checkouts.insert(name(&self.root));
        }
        if measure {
            let check = day.sizes.entry(name(&self.root)).or_default();
            check.measure(&folders, set, until, said);
        }
    }

    /// Whether a run here builds with Cargo, and nobody cleaned this checkout since the last look.
    fn is_new(&self, day: &Day) -> bool {
        !self.runs.is_empty() && !day.checkouts.contains(&name(&self.root))
    }

    fn size_due(&self, day: &Day) -> bool {
        old::CLEANS && !self.runs.is_empty()
            && day.sizes.get(&name(&self.root)).is_none_or(Checked::due)
    }

    /// How long the global settings keep what. Nothing goes when they cannot be read.
    fn settings(&self) -> Option<RetentionSection> {
        Some(load_global(self.home.root()).ok()?.global.retention)
    }

    /// Removes every build that nobody needs, at any time of the day, and waits for a look that
    /// another command has begun, because that may free enough. While the disk of the home is still
    /// `low`, more build folders go, the one unused longest first.
    fn make_room(&self, low: &dyn Fn() -> bool) -> Vec<String> {
        let (cache, mut said) = (self.home.path(Area::Cache), Vec::new());
        if let Some(set) = self.settings()
            && let Some(rule) = automatic(&set)
            && let Some(mut turn) = Turn::take(&self.home, true)
        {
            let rules = (rule, by_days::kept(&set));
            every_project(&cache, &mut turn, rules, How::Whole, &mut said);
            turn.write();
            let folders = old::of_checkout(&self.root, &self.runs);
            own_versions(&folders, rule, How::Whole, &mut said);
            said.extend(unused_longest(&cache, low));
        }
        said
    }

}

impl Checked {
    fn measure(&mut self, folders: &[Folder], set: &RetentionSection, until: Instant, said: &mut Vec<String>) {
        let now = now_ms();
        let daily = now.abs_diff(self.measured) >= DAY_MS;
        let enabled = set.checkout_builds > 0;
        let limit = if enabled { set.checkout_builds } else { RetentionSection::default().checkout_builds };
        let mut finished = true;
        for folder in folders {
            let since = if daily { 0 } else { self.at };
            let (size, cleaned) = folder.trim(limit, since, enabled, Some(until));
            finished &= !cleaned.busy && !cleaned.unfinished;
            if size.bytes > limit && now.abs_diff(self.warned) >= DAY_MS {
                said.push(super::old_builds::large(&size, &cleaned, limit, enabled));
                self.warned = now;
            }
        }
        if finished {
            self.at = now;
            if daily {
                self.measured = now;
            }
        }
    }
}

/// Removes the old versions in the checkout, and says whether that came to its end.
fn own_versions(folders: &[Folder], rule: Rule, how: How, said: &mut Vec<String>) -> bool {
    let mut ended = true;
    for folder in folders.iter().filter(|folder| folder.due()) {
        let cleaned = folder.clean(how.until(), rule);
        ended &= !cleaned.unfinished && !cleaned.busy;
        if cleaned.versions > 0 {
            said.push(removed(&cleaned));
        }
    }
    ended
}

/// Frees space for a run on `queue` that a disk below its floor would stop: what killed runs left
/// goes, every build that nobody needs, and then one build folder after the other for as long as the
/// disk needs it. Gives the disks as they are then.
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
        // A disk that cannot be read is not known to be full, so it takes no builds away.
        let full = || queue.disk_takes(&cache, 0) == Some(false);
        let low = || disk::needs_reclamation(&policy) && full();
        let _ = after.made_room.set(after.make_room(&low));
    }
    queue.disk_policy(worktree)
}

/// The part of the look that is the same after a run of any project. Each step waits for the ones
/// before it, and what the time does not reach is for the next answer. Says whether all came to its
/// end.
fn whole_home(
    home: &Home,
    turn: &mut Turn,
    set: &RetentionSection,
    until: Instant,
    said: &mut Vec<String>,
) -> bool {
    let (cache, kept) = (home.path(Area::Cache), by_days::kept(set));
    old_servers::clean(home, until, said)
        && automatic(set)
            .is_none_or(|rule| every_project(&cache, turn, (rule, kept), How::Until(until), said))
        && !old_projects(home, kept, until, said)
        && by_days::clear(home, set, until, said)
}

fn project_folders(cache: &Path) -> Vec<PathBuf> {
    let mut projects = upkeep::folders(cache);
    projects.retain(|dir| dir.file_name().is_some_and(super::project_name));
    projects
}

/// Removes the builds in the projects' `cache` that nobody needs: folders that nobody used for as long
/// as `kept`, and old versions by the `rule`. Says whether that came to its end.
fn every_project(
    cache: &Path,
    turn: &mut Turn,
    (rule, kept): (Rule, Duration),
    how: How,
    said: &mut Vec<String>,
) -> bool {
    let mut look = Look::new(cache, how, turn.notes(), (now_ms(), kept));
    let (mut all, mut shared) = (Pruned::default(), Vec::new());
    let projects = project_folders(cache);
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

/// Removes build folders of all projects until the disk is no longer `low`: the one unused longest
/// first, and of those last used on the same day the largest. So a build of the last 24 hours goes
/// only when no other is left, and one that a run has never does.
fn unused_longest(cache: &Path, low: &dyn Fn() -> bool) -> Option<String> {
    let now = now_ms();
    let mut unused = BTreeMap::<u64, Vec<PathBuf>>::new();
    for project in project_folders(cache) {
        for dir in Builds::at(&project).owned() {
            let used = (upkeep::Rule::OWNED.used)(&dir).and_then(unix_ms);
            if let Some(used) = used {
                let days = now.saturating_sub(used) / DAY_MS;
                unused.entry(days).or_default().push(dir);
            }
        }
    }
    let by_size = |mut of_day: Vec<PathBuf>| {
        of_day.sort_by_cached_key(|dir| Reverse(upkeep::bytes(dir)));
        of_day
    };
    let mut look = Look::new(cache, How::Whole, Notes::default(), (now, upkeep::KEPT));
    let rule = upkeep::Rule {
        all: true,
        ..upkeep::Rule::OWNED
    };
    let mut gone = Pruned::default();
    for dir in unused.into_values().rev().flat_map(by_size) {
        if !low() {
            break;
        }
        gone.add(upkeep::clean(vec![dir], &rule, &mut look));
    }
    let count = gone.folders.len();
    let bytes = format::bytes(gone.folders.iter().map(|folder| folder.bytes).sum());
    let which = match count {
        0 => return None,
        1 => "the build folder that was unused longest".to_owned(),
        count => format!("the {count} build folders that were unused longest"),
    };
    Some(format!(
        "removed {which} ({bytes}), because the disk has too little space left"
    ))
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
            "removed {bytes} of old Rust builds in fastgate's home{rest}"
        ));
    }
    ended
}

/// Removes old temporary projects and run graphs that nobody needs, begins run graphs anew that hold
/// far too much, and says whether the time was up before all that nobody needs was gone.
fn old_projects(home: &Home, kept: Duration, until: Instant, said: &mut Vec<String>) -> bool {
    let swept = fastgate_projects::sweep(home, kept, until);
    said.extend(said_of(&swept, kept));
    swept.more
}

/// One line for each kind of thing that the sweep did, when graphs are good for as long as `kept`.
fn said_of(swept: &Swept, kept: Duration) -> Vec<String> {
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
        let days = kept.as_secs() / 86_400 + 1;
        said.push(format!(
            "removed {graphs} that nothing used for {days} days, or for a week where the repository is \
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
