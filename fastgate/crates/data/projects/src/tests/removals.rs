use crate::busy::Queue;
use crate::holds::{self, Holds};
use crate::{Bytes, Removal, list, removal};
use fastgate_analytics::commands::{Command, Ended, record_ended};
use fastgate_analytics::{Store, projects, timings};
use fastgate_base::starter::Starter;
use fastgate_diag::codes::cli as code;
use fastgate_diag::codes::home::NEWER_STORE;
use fastgate_store::logs::started::Started;
use fastgate_store::run_graphs::Place;
use fastgate_store::{Area, CacheShare, Home, PROJECT_ID_FILE, ProjectId};
use fastgate_vulnerabilities::{Checked, Every, Policy};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const HERE: &str = "here-4f2a9c01d7be";
const THERE: &str = "there-0123456789ab";

/// Two projects that ran, side by side in one home.
struct Fixture {
    dir: tempfile::TempDir,
    home: Home,
}

pub(super) fn id(project: &str) -> ProjectId {
    ProjectId::explicit(project).expect("id")
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp");
        let home = Home::fixture(dir.path().join("home"));
        let fixture = Self { dir, home };
        for project in [HERE, THERE] {
            fixture.files(project);
            fixture.ran(project, 1_797_076_800_000);
            fixture.checked(project);
        }
        fixture
    }

    /// A file in every folder that the home keeps for `project`.
    fn files(&self, project: &str) {
        let text = |path: &Path| {
            fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            fs::write(path, format!("of {project}")).expect("write");
        };
        for area in holds::areas() {
            if area.kind() == fastgate_store::Kind::PerProject {
                let _ = self.home.project_dir(area, &id(project)).expect("claimed");
            }
            if area == Area::RunGraphs {
                self.graph(project, "one/.git");
                self.graph(project, "two/.git");
            }
            for folder in holds::folders(&self.home, area, &id(project)).expect("folders") {
                text(&folder.join("deep/file"));
            }
        }
        for share in CacheShare::ALL {
            let (dir, _) = self.home.cache_dir(share, &id(project)).expect("share");
            text(&dir.join("deep/file"));
        }
    }

    /// The folder of a run graph of `project`, whose repository lies at `git` in its checkout.
    fn graph(&self, project: &str, git: &str) -> PathBuf {
        let git = Path::new(&self.checkout(project)).join(git);
        let place = Place {
            project: &id(project),
            common_git_dir: &git,
            prefix: "",
        };
        place.make(&self.home).expect("made")
    }

    fn ran(&self, project: &str, started_ms: i64) {
        let command = Command {
            id: format!("{project}+{started_ms}"),
            short_id: None,
            project: project.into(),
            started_ms,
            command: "run".into(),
            args: None,
            started_by: Starter::Unknown,
            worktree: self.checkout(project),
            commit: None,
            filter: None,
            fastgate: "0".into(),
            report: None,
            exit: 0,
            whole: Duration::from_secs(4),
            parts: Err("the stages were left out".into()),
            wait_reason: None,
            wait_kind: None,
            edited: None,
            saved_ms: None,
            uncommitted: None,
            grant_bytes: None,
            grant_threads: None,
            widths: None,
            targets: Vec::new(),
            reused: Vec::new(),
            units: Vec::new(),
            failures: Vec::new(),
            graph: None,
        };
        let ended = Ended {
            command: Some(&command),
            ..Ended::default()
        };
        record_ended(&mut Store::open(&self.home).expect("store"), ended).expect("recorded");
    }

    fn checkout(&self, project: &str) -> String {
        let folder = self.dir.path().join(project);
        folder.to_str().expect("text").to_owned()
    }

    /// Notes a check for vulnerabilities, which names a project in a database of its own.
    fn checked(&self, project: &str) {
        let checked = Checked {
            excluded: vec!["Cargo.lock".into()],
            ..Checked::default()
        };
        let policy = Policy {
            fail_on: None,
            development: false,
            accept: Vec::new(),
            every: Every::default(),
        };
        let root = PathBuf::from(self.checkout(project));
        let name = || Some(project.to_owned());
        fastgate_vulnerabilities::note(&self.home, &root, name, &checked, &policy, 7);
    }

    /// Every file of the home whose path or content names `project`, with its bytes. SQLite leaves
    /// what was deleted in the free room of its file, so the databases are asked for their rows.
    fn naming(&self, project: &str) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut found = BTreeMap::new();
        let mut folders = vec![self.home.root().to_path_buf()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).expect("listed") {
                let path = entry.expect("entry").path();
                if path.is_dir() {
                    folders.push(path);
                } else if !path.to_string_lossy().contains(".sqlite") {
                    let bytes = fs::read(&path).expect("read");
                    let named = path.to_string_lossy().contains(project)
                        || String::from_utf8_lossy(&bytes).contains(project);
                    if named {
                        found.insert(path, bytes);
                    }
                }
            }
        }
        found
    }

    fn rows(&self, project: &str) -> BTreeMap<&'static str, u64> {
        let reader = timings::open_reader(&self.home).expect("reader");
        projects::rows(&reader.expect("a store"), project).expect("rows")
    }

    fn checks(&self, project: &str) -> usize {
        let all = fastgate_vulnerabilities::checkouts(&self.home).expect("checks");
        all.iter().filter(|(name, ..)| name == project).count()
    }

    /// Everything the home holds of `project`.
    fn all(
        &self,
        project: &str,
    ) -> (
        BTreeMap<PathBuf, Vec<u8>>,
        BTreeMap<&'static str, u64>,
        usize,
    ) {
        (
            self.naming(project),
            self.rows(project),
            self.checks(project),
        )
    }

    fn remove(&self, project: &str) -> fastgate_diag::Result<()> {
        let removal = Removal::start(&self.home)?;
        let store = removal.begin(&id(project))?;
        assert!(removal.take(store, &id(project), None)?, "all of it");
        Ok(())
    }

    /// As the next removal does.
    fn finish(&self) -> Vec<String> {
        let removal = Removal::start(&self.home).expect("the turn");
        let stopped = removal.finish_stopped(None).expect("finished");
        assert!(stopped.failed.is_empty() && !stopped.more, "{stopped:?}");
        stopped.finished
    }
}

fn nothing() -> (
    BTreeMap<PathBuf, Vec<u8>>,
    BTreeMap<&'static str, u64>,
    usize,
) {
    Default::default()
}

#[test]
fn a_removal_leaves_nothing_of_its_project_and_every_byte_of_the_other() {
    let f = Fixture::new();
    let other = f.all(THERE);
    let (files, rows, checks) = f.all(HERE);
    let folders = holds::areas().count() + CacheShare::ALL.len();
    assert!(files.len() >= folders, "{:?}", files.keys());
    assert!(rows.len() >= 3 && checks == 1, "{rows:?} {checks}");

    f.remove(HERE).expect("removed");

    assert_eq!(f.all(HERE), nothing());
    assert_eq!(f.all(THERE), other);
}

/// Every entry of the home is said to belong to projects or not, and the folders are where the
/// writers put them.
#[test]
fn every_folder_of_the_home_that_a_project_has_is_known() {
    let f = Fixture::new();
    for area in Area::ALL {
        let named = f
            .naming(HERE)
            .into_keys()
            .filter(|path| path.starts_with(f.home.path(area)));
        let is_folder = holds::areas().any(|own| own == area);
        assert_eq!(named.count() > 0, is_folder, "{}", area.name());
        if area.kind() == fastgate_store::Kind::PerProject {
            assert_eq!(holds::holds(area), Holds::Folders, "{}", area.name());
        }
    }
}

#[cfg(unix)]
#[test]
fn a_removal_that_is_stopped_at_any_folder_is_finished_as_far_as_it_came() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path, bits| {
        fs::set_permissions(path, fs::Permissions::from_mode(bits)).expect("chmod");
    };
    for area in holds::areas() {
        let f = Fixture::new();
        let other = f.all(THERE);
        // Nothing can be moved out of a folder that may not be written.
        let folder = holds::folders(&f.home, area, &id(HERE)).expect("folders")[0].clone();
        let parent = folder.parent().expect("parent").to_owned();
        mode(&parent, 0o500);
        if fs::write(parent.join("probe"), "").is_ok() {
            return; // The superuser writes anywhere, so nothing can be stopped this way.
        }
        f.remove(HERE).expect_err(area.name());
        mode(&parent, 0o700);
        if area == Area::Cache {
            let graphs = holds::folders(&f.home, Area::RunGraphs, &id(HERE)).expect("graphs");
            assert!(graphs.is_empty(), "passes must go before their cache files");
        }
        assert!(removal::began(&f.home, &id(HERE)).is_some());
        assert!(!f.rows(HERE).is_empty(), "the rows go after the folders");
        assert_eq!(f.all(THERE), other);

        assert_eq!(f.finish(), [HERE], "{}", area.name());
        let left = (f.rows(HERE).len(), f.checks(HERE));
        assert_eq!(left, (0, 0), "{}", area.name());
        assert_eq!(removal::began(&f.home, &id(HERE)), None);
        assert!(folder.exists(), "what was not moved waits for the next one");
        f.remove(HERE).expect("the rest");
        assert_eq!(f.all(HERE), nothing(), "{}", area.name());
        assert_eq!(f.all(THERE), other);
    }
}

#[test]
fn a_stopped_removal_leaves_what_came_after_it_began() {
    let f = Fixture::new();
    let removal = Removal::start(&f.home).expect("the turn");
    drop(removal.begin(&id(HERE)).expect("begun"));
    let moved = f.home.path(Area::Removed).join(id(HERE).folder_name());
    fs::create_dir(moved.join("cache-0")).expect("moved earlier");
    drop(removal);
    let later = removal::began(&f.home, &id(HERE)).expect("begun") + 60_000;
    f.ran(HERE, later);
    assert_eq!(f.rows(HERE)["command_run"], 2);
    assert_eq!(f.finish(), [HERE]);
    assert!(!moved.exists(), "what was moved is deleted");
    assert_eq!(f.rows(HERE)["command_run"], 1, "the later run is left");
    assert!(holds::folder(&f.home, Area::Cache, &id(HERE)).exists());
}

/// Only a newer fastgate can tell what a table that it added holds of a project, and only that one
/// can write a store that it changed for good.
#[test]
fn a_project_stays_whole_when_the_store_is_for_a_newer_fastgate() {
    let changes = [
        ("CREATE TABLE of_tomorrow (project TEXT)", "of_tomorrow"),
        (
            "PRAGMA user_version = 9999;
             UPDATE meta SET value = '9999' WHERE key = 'oldest_usable_schema'",
            "9999",
        ),
    ];
    for (change, named) in changes {
        let f = Fixture::new();
        let (files, checks) = (f.naming(HERE), f.checks(HERE));
        let mut store = Store::open(&f.home).expect("store");
        store
            .batch(|tx| tx.execute_batch(change))
            .expect("a newer fastgate wrote it");
        drop(store);
        let refused = f.remove(HERE).expect_err(change);
        assert_eq!(refused.code.id, NEWER_STORE.id, "{change}");
        assert!(refused.cause.contains(named), "{}", refused.cause);
        assert_eq!(
            (f.naming(HERE), f.checks(HERE)),
            (files, checks),
            "{change}"
        );
        assert_eq!(removal::began(&f.home, &id(HERE)), None, "{change}");
    }
}

/// The daily removal has only so long.
#[test]
fn a_removal_whose_time_is_up_is_finished_by_the_next_one() {
    let f = Fixture::new();
    let other = f.all(THERE);
    let removal = Removal::start(&f.home).expect("the turn");
    let store = removal.begin(&id(HERE)).expect("begun");
    let ended = removal.take(store, &id(HERE), Some(Instant::now()));
    assert!(!ended.expect("stopped"));
    let again = removal.finish_stopped(Some(Instant::now()));
    let again = again.expect("stopped again");
    assert!(again.more && again.finished.is_empty(), "{again:?}");
    assert!(removal::began(&f.home, &id(HERE)).is_some());
    drop(removal);
    assert_eq!(f.finish(), [HERE]);
    assert_eq!(f.all(HERE), nothing());
    assert_eq!(f.all(THERE), other);
}

#[test]
fn what_a_stopped_removal_left_without_a_name_is_deleted() {
    let f = Fixture::new();
    let removed = f.home.path(Area::Removed);
    f.remove(HERE).expect("removed");
    fs::create_dir_all(removed.join("half/cache-0")).expect("mkdir");
    assert_eq!(f.finish(), [""; 0]);
    assert!(!removed.join("half").exists());
}

#[test]
fn only_one_removal_runs_at_a_time() {
    let f = Fixture::new();
    let first = Removal::start(&f.home).expect("the turn");
    let second = Removal::start(&f.home).expect_err("refused");
    assert_eq!(second.code.id, code::PROJECT_ACTIVE.id);
    drop(first);
    let _ = Removal::start(&f.home).expect("the turn is free");
}

#[test]
fn the_size_is_what_its_folders_take() {
    let f = Fixture::new();
    let all = Bytes::of(&f.home, &id(HERE));
    let builds = fs::write(
        f.home
            .path(Area::Cache)
            .join(id(HERE).folder_name())
            .join("lanes/big"),
        vec![1; 1 << 20],
    );
    builds.expect("write");
    let more = Bytes::of(&f.home, &id(HERE));
    if cfg!(windows) {
        assert_eq!(all.total(), None, "not measured there");
        return;
    }
    assert_eq!((more.logs, more.passes), (all.logs, all.passes));
    assert!(more.builds >= all.builds.map(|bytes| bytes + (1 << 20)));
    assert!(all.logs > Some(0) && all.passes > Some(0));
    let parts = [all.logs, all.passes, all.builds, all.graph, all.removed];
    assert!(all.graph > Some(0));
    assert_eq!(all.total(), Some(parts.into_iter().flatten().sum()));
    assert_eq!(Bytes::of(&f.home, &id("nobody")).total(), Some(0));
}

#[test]
fn a_run_that_left_its_start_keeps_the_project_until_it_ends() {
    let f = Fixture::new();
    assert_eq!(Queue::idle().uses(&f.home, &id(HERE)), None);
    let (worktree, start) = (f.dir.path().join(HERE), Started::now("run"));
    start.keep(&f.home, &id(HERE), &worktree);
    let why = Queue::idle().uses(&f.home, &id(HERE)).expect("in use");
    assert!(why.contains("is alive"), "{why}");
    assert_eq!(Queue::idle().uses(&f.home, &id(THERE)), None);
    start.ended(1, 0, None).keep(&f.home, &id(HERE), &worktree);
    assert_eq!(Queue::idle().uses(&f.home, &id(HERE)), None);
}

#[test]
fn a_project_with_only_a_folder_is_listed_too() {
    let f = Fixture::new();
    let _ = f
        .home
        .project_dir(Area::Cache, &id("quiet"))
        .expect("claimed");
    let found = list::known(&f.home).expect("known");
    assert_eq!(found.keys().collect::<Vec<_>>(), [HERE, "quiet", THERE]);
    assert_eq!(found["quiet"].last_ms, None);
    assert_eq!(found[HERE].runs, 1);
    let there = PathBuf::from(f.checkout(THERE));
    assert!(
        found[THERE]
            .checkouts
            .contains_key(there.to_str().expect("text"))
    );
    assert!(!found.contains_key(PROJECT_ID_FILE));
}

#[test]
fn go_link_jobs_count_as_builds_and_leave_with_their_project() {
    let f = Fixture::new();
    let bytes = || Bytes::of(&f.home, &id(HERE)).builds.unwrap();
    let before = bytes();
    let jobs = |project| {
        let checkout = f.checkout(project);
        let (path, _) = f.home.go_temp(&id(project), Path::new(&checkout)).unwrap();
        fs::write(path.join("program"), vec![1; 16384]).unwrap();
        path
    };
    let own = jobs(HERE);
    let other = jobs(THERE);
    assert!(bytes() > before);
    f.remove(HERE).unwrap();
    assert!(!own.exists());
    assert!(other.join("program").is_file());
}
