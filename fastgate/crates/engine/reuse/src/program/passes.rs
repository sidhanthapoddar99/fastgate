//! The passes kept under program keys: one empty file per key in a folder of the project's, which
//! every checkout of the project shares.
//!
//! A test that ended red loses every pass it has, over any files, whichever way its run was asked
//! for. [`Passes::red`] leaves a mark for it, and that mark stands in the name of each pass that is
//! made after it. So a pass from before the mark, also one that a run from before it stores later,
//! has a name that no look makes any more. Where the mark cannot be written, all passes go and the
//! [`era`] of the folder ends, so a run from before that stores none either.

use super::Key;
use fastgate_base::fs::{atomic, era, flock};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::{fs, io};

/// Past this many kept passes the folder starts empty again, so it never grows without end.
const MOST: usize = 100_000;
/// The folder of the marks in the folder of the passes: one file for each test that ever was red.
const RED: &str = "red";
/// Whoever stores a pass shares its lock, and whoever ends some has it alone.
const LOCK: &str = "lock";
/// The file of the era.
const ERA: &str = "era";

/// Whether a run may answer a program from its kept pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Every program runs, as with `--no-cache`.
    Off,
    /// Every program runs, and the run says which ones would have kept their pass.
    Shadow,
    /// A kept pass answers, but for a sample the caller draws, which runs to check it.
    On,
}

/// What a run does with one program.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// No pass is kept under its key, or reuse is off: it runs.
    Run,
    /// Its kept pass answers.
    Kept,
    /// A pass is kept, and it runs to check it: a sample, or a shadow run.
    Check,
}

/// Where the pass of a test lies, as a look before its run found it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Under {
    pub key: Key,
    test: String,
    /// The name of the file, `None` when the mark of the test's last red end could not be read.
    file: Option<String>,
}

/// The kept passes of one project's programs.
pub struct Passes {
    dir: PathBuf,
    /// The era in which this run began. Without one it stores nothing.
    era: Option<String>,
}

impl Passes {
    /// The passes in `dir`, for a run that ends some and adds none.
    pub fn new(dir: &Path) -> Self {
        let dir = dir.to_path_buf();
        Self { dir, era: None }
    }

    /// The passes in `dir`, which this makes, for a run that may add to them. It starts none of the
    /// programs before.
    pub fn open(dir: &Path) -> Self {
        // A red end leaves its mark only where the folder is, so it is there before the first look.
        let _ = fs::create_dir_all(dir);
        let mut passes = Self::new(dir);
        let full = fs::read_dir(dir).is_ok_and(|entries| entries.take(MOST + 1).count() > MOST);
        if full {
            // Losing them costs runs, never an answer.
            passes.clear();
        }
        passes.era = era::now(&dir.join(ERA)).or_else(|| passes.begin());
        passes
    }

    /// Begins the next era.
    fn begin(&self) -> Option<String> {
        let _alone = self.lock(fs::File::lock).ok()?;
        let era = self.dir.join(ERA);
        era::begin(&era).ok()?;
        era::now(&era)
    }

    /// What a run in `mode` does with the program of `key`, which is the test `test` of the project,
    /// and where its pass lies. `draw` says whether this one is a sample, and is asked only when a
    /// pass is kept.
    pub fn look(
        &self,
        key: Key,
        test: &str,
        mode: Mode,
        draw: &mut dyn FnMut() -> bool,
    ) -> (Look, Under) {
        let file = self.file(&key, test).ok();
        let kept = (file.as_ref()).is_some_and(|file| self.dir.join(file).is_file());
        let look = match mode {
            _ if mode == Mode::Off || !kept => Look::Run,
            Mode::On if !draw() => Look::Kept,
            _ => Look::Check,
        };
        let test = test.to_owned();
        (look, Under { key, test, file })
    }

    /// Keeps the pass of a run that began after the look which gave `under`, unless the test was red
    /// since then in any run.
    pub fn store(&self, under: &Under) -> Result<(), String> {
        let _shared = self.lock(fs::File::lock_shared).map_err(said)?;
        if self.era.is_none() || self.era != era::now(&self.dir.join(ERA)) {
            return Err("a red end in another run could not be written down meanwhile".into());
        }
        let now = self.file(&under.key, &under.test).map_err(said)?;
        if under.file.as_ref() != Some(&now) {
            return Err("the test was red in another run meanwhile".into());
        }
        // The file is whole or absent, and only whether it is there counts.
        atomic::write_unflushed(&self.dir.join(now), b"").map_err(|why| why.cause)
    }

    /// Ends every pass of the test `test`, after it ended and was not a pass. A project whose tests
    /// never looked for a pass keeps no mark.
    pub fn red(&self, test: &str) {
        if !self.dir.is_dir() {
            return;
        }
        let alone = self.lock(fs::File::lock);
        let marks = self.dir.join(RED);
        let marked = fs::create_dir_all(&marks).map_err(said).and_then(|()| {
            let mark = marks.join(digest(&[test]));
            atomic::write_unflushed(&mark, unique().as_bytes()).map_err(|why| why.cause)
        });
        if alone.is_err() || marked.is_err() {
            // Such as on a full disk, where a file can still be deleted.
            let _ = era::end(&self.dir.join(ERA));
            self.clear();
        }
    }

    /// Waits until the disk holds the marks that [`Self::red`] left, so a power cut brings no pass back.
    /// Asked once after the last of them, because each wait costs time.
    pub fn flush_marks(&self) {
        // A mark whose text the disk lost is an empty one, and that ends the passes too.
        let _ = atomic::flush_dir(&self.dir.join(RED));
    }

    /// Deletes the pass of `under`, after its test was not a pass. The mark of [`Self::red`] ends it
    /// too, but an older version of fastgate on the same home reads no marks.
    pub fn forget(&self, under: &Under) {
        if let Some(file) = &under.file {
            let _ = fs::remove_file(self.dir.join(file));
        }
    }

    /// Deletes every pass, and no mark, because a run under way can still store one.
    fn clear(&self) {
        let entries = fs::read_dir(&self.dir).into_iter().flatten().flatten();
        for entry in entries.filter(|entry| entry.file_name() != LOCK && entry.file_name() != ERA) {
            if entry.file_type().is_ok_and(|kind| kind.is_file()) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }

    /// The name of the pass under `key` now. A test that never was red has its key alone.
    fn file(&self, key: &Key, test: &str) -> io::Result<String> {
        match fs::read_to_string(self.dir.join(RED).join(digest(&[test]))) {
            Ok(mark) => Ok(digest(&[key.as_str(), &mark])),
            Err(why) if why.kind() == io::ErrorKind::NotFound => Ok(key.as_str().to_owned()),
            Err(why) => Err(why),
        }
    }

    fn lock(&self, take: fn(&fs::File) -> io::Result<()>) -> io::Result<flock::FileLock> {
        let refusal = "the lock of the kept passes is not a regular file";
        let file = flock::open_private_lock(&self.dir.join(LOCK), refusal)?;
        take(&file)?;
        Ok(flock::FileLock::from_locked(file))
    }
}

fn said(why: io::Error) -> String {
    why.to_string()
}

fn digest(words: &[&str]) -> String {
    let mut hash = Sha256::new();
    for word in words {
        hash.update((word.len() as u64).to_le_bytes());
        hash.update(word);
    }
    fastgate_base::hex::encode(hash.finalize())
}

/// What no other mark says. An equal one would bring back the passes that a mark between the two
/// had ended.
fn unique() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let next = NEXT.fetch_add(1, Ordering::Relaxed);
    let now = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
    format!("{}-{}-{next}", now.as_nanos(), std::process::id())
}

/// Whether a program's pass may be stored: it passed on its first attempt, and its key after the
/// run is the key it ran under, so nothing it rests on changed while it ran.
pub fn storable(passed_first: bool, before: &Key, after: Option<&Key>) -> bool {
    passed_first && after == Some(before)
}
