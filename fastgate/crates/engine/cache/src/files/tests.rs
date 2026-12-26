use super::*;
use seen::Seen;
use std::cell::{Cell, RefCell};
use std::fs::{self, File, FileTimes};
use std::sync::atomic::AtomicU64;
use std::thread::sleep;
use std::time::Duration;

mod ignored;
mod ignored_index;
mod index;
mod key;
mod list;
mod packages;
mod private;
mod record;
#[cfg(unix)]
mod shut;
mod walk;

type Hook = Box<dyn FnOnce()>;

thread_local! {
    /// Each test can hold the clock still while Git and the file system do their work.
    static FIXED: Cell<Option<SystemTime>> = const { Cell::new(None) };
    /// The caller and its parallel readers share a counter for this test alone.
    pub(super) static HASHED: Arc<AtomicU64> = Arc::default();
    static IGNORED_LISTS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    /// What this thread read from disk for ignored walks: Git's ignored inventory, folders and
    /// package records, by absolute path.
    static ON_DISK: RefCell<Vec<(OnDisk, PathBuf)>> = const { RefCell::new(Vec::new()) };
    /// The paths whose output proof this thread's walks worked out, once per time.
    static PROVED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static AFTER_LIST: RefCell<Option<Hook>> = const { RefCell::new(None) };
    static AFTER_READ: RefCell<Option<Hook>> = const { RefCell::new(None) };
    /// What to do once a folder whose path ends so is enumerated.
    static AFTER_LISTING: RefCell<Option<(PathBuf, Hook)>> = const { RefCell::new(None) };
    /// How many times this thread's looks asked Git for the list, and read the index on disk.
    static ASKED: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

pub(super) fn listed_ignored(path: &str) {
    IGNORED_LISTS.with_borrow_mut(|lists| lists.push(path.to_owned()));
}

/// What an ignored walk read from disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OnDisk {
    Inventory,
    Folder,
    Record,
    /// The entry's own type, which does not follow a link.
    Link,
}

pub(super) fn read_on_disk(what: OnDisk, path: &Path) {
    ON_DISK.with_borrow_mut(|read| read.push((what, path.to_owned())));
}

/// Takes what this thread read from disk for ignored walks since the last call.
pub(crate) fn taken_on_disk() -> Vec<(OnDisk, PathBuf)> {
    ON_DISK.take()
}

pub(super) fn proved(path: &str) {
    PROVED.with_borrow_mut(|proved| proved.push(path.to_owned()));
}

/// Takes the paths whose output proof this thread's walks worked out since the last call.
pub(crate) fn taken_proofs() -> Vec<String> {
    PROVED.take()
}

pub(super) fn after_git_lists() {
    ASKED.set((ASKED.get().0 + 1, ASKED.get().1));
    if let Some(hook) = AFTER_LIST.take() {
        hook();
    }
}

pub(super) fn after_index_read() {
    ASKED.set((ASKED.get().0, ASKED.get().1 + 1));
}

/// How many times this thread's looks asked Git for the list, and read the index on disk.
pub(crate) fn asked() -> (usize, usize) {
    ASKED.get()
}

/// Runs `hook` once, right after the next folder whose path ends with `folder` is enumerated.
#[cfg(unix)]
pub(crate) fn after_listing(folder: impl Into<PathBuf>, hook: Hook) {
    AFTER_LISTING.set(Some((folder.into(), hook)));
}

pub(super) fn listed_folder(full: &Path) {
    let due =
        AFTER_LISTING.with_borrow(|due| due.as_ref().is_some_and(|(end, _)| full.ends_with(end)));
    if let Some((_, hook)) = due.then(|| AFTER_LISTING.take()).flatten() {
        hook();
    }
}

pub(super) fn after_read() {
    if let Some(hook) = AFTER_READ.take() {
        hook();
    }
}

/// A checkout and a folder for its index.
struct Fixture {
    home: tempfile::TempDir,
    root: PathBuf,
    exclude: fastgate_workspace::config::FastIgnore,
}

pub(super) fn git(root: &Path, args: &[&str]) {
    let ran = fastgate_base::test_git::command(root)
        .args(["-c", "user.name=a", "-c", "user.email=a@example.com"])
        .args([
            "-c",
            "core.autocrlf=false",
            "-c",
            "protocol.file.allow=always",
        ])
        .args(args)
        .output()
        .expect("git starts");
    let why = String::from_utf8_lossy(&ran.stderr);
    assert!(ran.status.success(), "git {args:?}: {why}");
}

fn until() -> Instant {
    Instant::now() + Duration::from_secs(60)
}

impl Fixture {
    /// A commit of `files`, each with its own path as its text.
    fn new(files: &[&str]) -> Self {
        let home = tempfile::tempdir().expect("a folder");
        let root = home.path().join("checkout");
        fs::create_dir(&root).expect("a checkout");
        let root = fastgate_base::path::canonical(root).expect("resolved");
        git(&root, &["init", "-q"]);
        let fixture = Self {
            home,
            root,
            exclude: Default::default(),
        };
        for path in files {
            fixture.write(path, path);
        }
        git(&fixture.root, &["add", "-A"]);
        git(&fixture.root, &["commit", "-q", "--allow-empty", "-m", "x"]);
        fixture
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().expect("a parent")).expect("folders");
        fs::write(path, text).expect("written");
    }

    /// Other bytes of the same length. Restore the write time where a separate change time
    /// records the edit. On Windows give the write a distinct timestamp even on a coarse clock.
    fn swap(&self, path: &str, text: &str) {
        let path = self.root.join(path);
        let meta = fs::metadata(&path).expect("a file");
        assert_eq!(meta.len(), text.len() as u64, "the same size");
        // A tick, so the change time moves on a kernel with a coarse clock.
        sleep(Duration::from_millis(10));
        fs::write(&path, text).expect("written");
        let old = meta.modified().expect("a time");
        let changed = if cfg!(windows) {
            old - Duration::from_secs(2)
        } else {
            old
        };
        let times = FileTimes::new().set_modified(changed);
        let file = File::options().write(true).open(&path).expect("opened");
        file.set_times(times).expect("set the write time");
    }

    fn index(&self) -> PathBuf {
        self.home.path().join("index")
    }

    fn try_at(&self, root: &Path) -> Result<Files, Unkeyable> {
        let repo = Repo::open(root).expect("a checkout");
        Files::look(&repo, &self.index(), &self.exclude, until())
    }

    fn look(&self) -> Files {
        self.try_at(&self.root).expect("a look")
    }

    /// A look that a later look confirms.
    fn confirmed(&self) -> Files {
        let repo = Repo::open(&self.root).expect("a checkout");
        let look = Files::look_with(&repo, &self.index(), &self.exclude, until(), None, true);
        look.expect("a look")
    }

    fn refusal(&self) -> String {
        let files = self.look();
        let refused: Vec<_> = files.refused().map(|(_, why)| why).collect();
        assert_eq!(refused.len(), 1, "{refused:?}");
        refused[0].to_owned()
    }

    /// A look that trusts no index.
    fn afresh(&self) -> Files {
        fs::remove_dir_all(self.index()).ok();
        self.look()
    }
}

pub(crate) fn now() -> SystemTime {
    FIXED.get().unwrap_or_else(SystemTime::now)
}

/// Make every look see this file at its write time.
pub(crate) fn just_written(path: &Path) -> SystemTime {
    let at = fs::metadata(path).unwrap().modified().unwrap();
    FIXED.set(Some(at));
    at
}

/// Put the look beyond the quiet window, including writes during fixture setup.
pub(crate) fn later() {
    FIXED.set(Some(SystemTime::now() + Duration::from_secs(60)));
}

fn names(files: &[&str]) -> Vec<PathBuf> {
    files.iter().map(PathBuf::from).collect()
}

fn changed(files: &[&str]) -> Result<(), Changed> {
    Err(Changed::Files(names(files)))
}

fn link(target: impl AsRef<Path>, at: PathBuf) {
    fastgate_base::fs::link::symlink(target.as_ref(), &at).expect("a link");
}
