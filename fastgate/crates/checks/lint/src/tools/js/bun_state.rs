//! `bun check`'s incremental state: one file per unit in fastgate's home, trusted only under a
//! judged mark that binds its bytes, Bun's version and the configs, and given to each run under a
//! name of that run's own, so no other writer can change the file a later run trusts.
//!
//! Every call names a state file, because a tsconfig with `incremental` or `composite` makes Bun
//! keep state without being asked, beside the tsconfig. A call that keeps no state gets an empty
//! folder of its own that is deleted after it. So does tsc for a project with `composite`, which
//! can't go without a state file.

use crate::run::{CheckoutDir, Ctx, Watch, invoke, unique, unit_folder};
use crate::tool::Argv;
use fastgate_base::fs::flock::{FileLock, open_lock_file};
use fastgate_diag::findings::result::Status;
use fastgate_workspace::check::Unit;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{self, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

/// The word the command table holds where the run puts the state file's path. A call that still
/// holds it is refused.
pub(crate) const UNSET: &str = "<fastgate: bun check state>";

/// The ending Bun gives the name in `--tsBuildInfoFile`.
const ENDING: &str = ".bun-check.tsbuildinfo";

/// The name of the file a judged run left, before its ending.
const TRUSTED: &str = "state";

/// The start of the name each run gives its own file.
const RUN: &str = "run-";

/// The state of one run.
pub(crate) enum State {
    /// No state is read or kept: Bun writes into a private, empty folder that is deleted after.
    Cold(Throwaway),
    /// The unit's kept state, under its lock for this run, in the checkout's folder.
    Warm(Kept, CheckoutDir),
}

/// A private folder, made empty for one call and deleted with it.
pub(crate) struct Throwaway {
    dir: PathBuf,
}

/// The unit's state folder, held by this run alone.
pub(crate) struct Kept {
    dir: PathBuf,
    /// This run's own name, before its ending.
    run: String,
    /// What the mark binds besides the file's bytes.
    stamp: String,
    _alone: FileLock,
}

/// Puts the state words in `argv`. A unit that asks for state, and whose folder no other run
/// holds, gets the kept state; any other gets an empty folder of its own.
pub(crate) fn take(
    unit: &Unit,
    ctx: &Ctx<'_>,
    watch: &Watch,
    argv: &mut Argv,
    version: &str,
) -> invoke::Result<State> {
    let fault = |why: io::Error| {
        invoke::unreadable(unit, &format!("could not prepare Bun's state file: {why}"))
    };
    let kept = if crate::tools::state::keeps(unit, ctx) {
        // The stamp is read before the lock, so a config that cannot be read fails the run.
        let stamp = crate::tools::state::stamp(unit, ctx, watch, version)?;
        folder(unit, ctx).and_then(|(dir, own)| Some((Kept::open(dir, stamp)?, own)))
    } else {
        None
    };
    let state = match kept {
        Some((kept, own)) => State::Warm(kept.map_err(fault)?, own),
        None => State::Cold(Throwaway::new().map_err(fault)?),
    };
    put(argv, &state.file(), matches!(state, State::Warm(..)))
        .map_err(|why| invoke::unreadable(unit, why))?;
    Ok(state)
}

/// Puts `file` where the table holds [`UNSET`], and turns on Bun's state when `incremental`.
fn put(argv: &mut Argv, file: &Path, incremental: bool) -> Result<(), &'static str> {
    let file = file
        .to_str()
        .ok_or("needs a UTF-8 path for Bun's state file")?;
    let at = argv.tail.iter().position(|word| word == UNSET);
    let at = at.ok_or("has no place for Bun's state file")?;
    argv.tail[at] = file.to_owned();
    if incremental {
        argv.tail.push("--incremental".into());
    }
    Ok(())
}

/// Gives tsc a state file in an empty folder in place of the words that turn its state off, which it
/// refuses for a project with `composite`.
pub(crate) fn for_composite(argv: &mut Argv) -> io::Result<Throwaway> {
    let throwaway = Throwaway::new()?;
    let file = throwaway.file();
    let file = file.to_str().ok_or(io::ErrorKind::InvalidFilename)?;
    let at = argv.tail.iter().position(|word| word == "--incremental");
    let at = at.ok_or(io::ErrorKind::NotFound)?;
    let own = ["--tsBuildInfoFile".to_owned(), file.to_owned()];
    argv.tail.splice(at..at + 2, own);
    Ok(throwaway)
}

/// Words that never read or keep state: `words` without `--incremental`, and with a state file
/// in `throwaway`. For the calls that only list the program.
pub(crate) fn stateless(
    words: &mut Vec<String>,
    throwaway: &Throwaway,
) -> Result<(), &'static str> {
    words.retain(|word| word != "--incremental" && word != "-i");
    let at = words.iter().position(|word| word == "--tsBuildInfoFile");
    let at = at.ok_or("has no place for Bun's state file")? + 1;
    let file = throwaway.file();
    let file = file
        .to_str()
        .ok_or("needs a UTF-8 path for Bun's state file")?;
    let word = words
        .get_mut(at)
        .ok_or("has no place for Bun's state file")?;
    *word = file.to_owned();
    Ok(())
}

/// Whether `words` name a state file, so Bun can never write one beside the tsconfig.
pub(crate) fn named(words: &[String]) -> bool {
    let at = words.iter().position(|word| word == "--tsBuildInfoFile");
    at.and_then(|at| words.get(at + 1))
        .is_some_and(|word| word != UNSET && Path::new(word).is_absolute())
}

/// The unit's state folder in the home. `None` when the run has none, which then keeps no state.
fn folder(unit: &Unit, ctx: &Ctx<'_>) -> Option<(PathBuf, CheckoutDir)> {
    ctx.control.project?;
    let own = CheckoutDir::open(ctx).ok()?;
    let name = unit_folder(unit, "bun-check", &unit.cwd(ctx.root));
    Some((own.folder(&name).ok()?, own))
}

/// The digest a mark holds: the stamp and the bytes of the file it trusts.
fn mark_of(stamp: &str, file: &Path) -> io::Result<Vec<u8>> {
    let bytes = fs::read(file)?;
    let mut all = Sha256::new();
    all.update(stamp);
    all.update([0]);
    all.update(Sha256::digest(&bytes));
    Ok(fastgate_base::hex::encode(all.finalize()).into_bytes())
}

/// Removes `path`, which may be gone already.
fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(gone) if gone.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

impl State {
    /// The path given to `--tsBuildInfoFile`, to which Bun adds its ending.
    fn file(&self) -> PathBuf {
        match self {
            Self::Cold(throwaway) => throwaway.file(),
            Self::Warm(kept, _) => kept.dir.join(&kept.run),
        }
    }

    /// Keeps what a judged warm run left. A cold run that failed deletes the kept state too,
    /// because a full check found what that state's runs may have passed.
    pub(crate) fn settle(
        self,
        unit: &Unit,
        ctx: &Ctx<'_>,
        status: Status,
        read: &BTreeSet<String>,
    ) {
        match self {
            Self::Warm(kept, _own) => {
                kept.settle(status != Status::NotRun && crate::tools::state::settled(read))
            }
            Self::Cold(_) if status == Status::Failed => forget(unit, ctx),
            Self::Cold(_) => {}
        }
    }
}

/// Deletes the unit's kept state and its mark, waiting for a run that holds them.
pub(crate) fn forget(unit: &Unit, ctx: &Ctx<'_>) {
    let Some((dir, _own)) = folder(unit, ctx) else {
        return;
    };
    let Ok(lock) = open_lock_file(&dir.with_extension("lock")) else {
        return;
    };
    let Ok(_alone) = FileLock::exclusive(lock) else {
        return;
    };
    let _ = remove(&dir.with_extension("judged"));
    let _ = remove(&dir.join(format!("{TRUSTED}{ENDING}")));
}

impl Throwaway {
    pub(crate) fn new() -> io::Result<Self> {
        let dir = std::env::temp_dir().join(format!("fastgate-bun-check-{}", unique()));
        // Windows makes a user's temporary folder private to that user already.
        #[cfg(unix)]
        let builder = {
            let mut builder = fs::DirBuilder::new();
            std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
            builder
        };
        #[cfg(not(unix))]
        let builder = fs::DirBuilder::new();
        builder.create(&dir)?;
        Ok(Self { dir })
    }

    fn file(&self) -> PathBuf {
        self.dir.join(TRUSTED)
    }

    /// The empty folder itself, for a call that must read no project file.
    pub(crate) fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for Throwaway {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Kept {
    /// Holds `dir` for this run. Under the lock, the files of other runs are deleted, and the
    /// trusted file is given this run's name only when the mark binds its bytes and `stamp`; any
    /// other is deleted. `None` when another run holds the folder.
    fn open(dir: PathBuf, stamp: String) -> Option<io::Result<Self>> {
        let lock = match open_lock_file(&dir.with_extension("lock")) {
            Ok(lock) => lock,
            Err(why) => return Some(Err(why)),
        };
        let alone = match FileLock::try_exclusive(lock) {
            Ok(alone) => alone,
            Err(TryLockError::WouldBlock) => return None,
            Err(TryLockError::Error(why)) => return Some(Err(why)),
        };
        Some(Self::held(dir, stamp, alone))
    }

    fn held(dir: PathBuf, stamp: String, alone: FileLock) -> io::Result<Self> {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if name.to_string_lossy().starts_with(RUN) {
                remove(&entry.path())?;
            }
        }
        let mark = dir.with_extension("judged");
        let last = match fs::read(&mark) {
            Ok(last) => {
                remove(&mark)?;
                Some(last)
            }
            Err(gone) if gone.kind() == io::ErrorKind::NotFound => None,
            Err(other) => return Err(other),
        };
        let trusted = dir.join(format!("{TRUSTED}{ENDING}"));
        let run = format!("{RUN}{}", unique());
        let bound = match &last {
            Some(last) => mark_of(&stamp, &trusted).is_ok_and(|now| &now == last),
            None => false,
        };
        if bound {
            fs::rename(&trusted, dir.join(format!("{run}{ENDING}")))?;
        } else {
            remove(&trusted)?;
        }
        Ok(Self {
            dir,
            run,
            stamp,
            _alone: alone,
        })
    }

    /// Makes this run's file the trusted one, with its mark, when `judged`; deletes it otherwise.
    /// A mark that cannot be written costs only speed.
    fn settle(self, judged: bool) {
        let own = self.dir.join(format!("{}{ENDING}", self.run));
        let trusted = self.dir.join(format!("{TRUSTED}{ENDING}"));
        if judged && fs::rename(&own, &trusted).is_ok() {
            if let Ok(mark) = mark_of(&self.stamp, &trusted) {
                let _ = fs::write(self.dir.with_extension("judged"), mark);
            }
        } else {
            let _ = remove(&own);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(dir: &Path, stamp: &str) -> Kept {
        Kept::open(dir.to_owned(), stamp.to_owned())
            .expect("not held")
            .expect("opened")
    }

    /// Writes what Bun would leave under the run's own name.
    fn bun_writes(kept: &Kept, text: &str) {
        fs::write(kept.dir.join(format!("{}{ENDING}", kept.run)), text).expect("state");
    }

    /// Whether the run finds a state file under its own name.
    fn finds(kept: &Kept) -> bool {
        kept.dir.join(format!("{}{ENDING}", kept.run)).is_file()
    }

    fn folder() -> (tempfile::TempDir, PathBuf) {
        let home = tempfile::tempdir().expect("a folder");
        let dir = home.path().join("bun-check-1");
        fs::create_dir(&dir).expect("the state folder");
        (home, dir)
    }

    #[test]
    fn a_judged_runs_state_is_given_to_the_next_run_like_it() {
        let (_home, dir) = folder();
        let first = kept(&dir, "bun 1.5.0");
        assert!(!finds(&first));
        bun_writes(&first, "state");
        first.settle(true);
        let second = kept(&dir, "bun 1.5.0");
        assert!(finds(&second));
    }

    #[test]
    fn the_mark_binds_the_bytes_of_the_state_file_and_bun_version() {
        let (_home, dir) = folder();
        let first = kept(&dir, "bun 1.5.0");
        bun_writes(&first, "state");
        first.settle(true);
        // Another writer changes the trusted file after the mark.
        fs::write(dir.join(format!("{TRUSTED}{ENDING}")), "changed").expect("a write");
        let second = kept(&dir, "bun 1.5.0");
        assert!(!finds(&second), "a file whose bytes the mark does not bind");
        assert!(
            !dir.join(format!("{TRUSTED}{ENDING}")).exists(),
            "is deleted"
        );
        bun_writes(&second, "state");
        second.settle(true);
        let third = kept(&dir, "bun 1.5.1");
        assert!(!finds(&third), "another Bun's state");
    }

    #[test]
    fn a_run_that_was_not_judged_leaves_no_state() {
        let (_home, dir) = folder();
        let first = kept(&dir, "bun 1.5.0");
        bun_writes(&first, "state");
        first.settle(false);
        assert!(!finds(&kept(&dir, "bun 1.5.0")));
    }

    #[test]
    fn an_orphan_writer_can_never_leave_a_file_a_later_run_trusts() {
        let (_home, dir) = folder();
        let first = kept(&dir, "bun 1.5.0");
        bun_writes(&first, "state");
        first.settle(true);
        // A run that was killed: dropped without settling, its file keeps its own name.
        let killed = kept(&dir, "bun 1.5.0");
        assert!(finds(&killed));
        let orphan = killed.dir.join(format!("{}{ENDING}", killed.run));
        drop(killed);
        let next = kept(&dir, "bun 1.5.0");
        assert!(!orphan.exists(), "an orphan's file is deleted");
        assert!(!finds(&next), "and the state it took is gone with it");
        // A stray Bun writes its own name late: the next open deletes it and never trusts it.
        fs::write(dir.join(format!("{RUN}stray{ENDING}")), "stray").expect("a stray write");
        next.settle(false);
        let after = kept(&dir, "bun 1.5.0");
        assert!(!finds(&after));
        assert!(!dir.join(format!("{RUN}stray{ENDING}")).exists());
    }

    #[test]
    fn a_held_folder_gives_the_run_no_state() {
        let (_home, dir) = folder();
        let holder = kept(&dir, "bun 1.5.0");
        assert!(Kept::open(dir.clone(), "bun 1.5.0".into()).is_none());
        drop(holder);
        assert!(Kept::open(dir, "bun 1.5.0".into()).is_some());
    }

    #[test]
    fn a_throwaway_folder_is_private_empty_and_deleted_after() {
        let throwaway = Throwaway::new().expect("a folder");
        let dir = throwaway.dir.clone();
        assert_eq!(fs::read_dir(&dir).expect("listed").count(), 0);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&dir).expect("its mode").permissions().mode();
            assert_eq!(mode & 0o077, 0, "{mode:o}");
        }
        fs::write(
            throwaway.file().with_extension("bun-check.tsbuildinfo"),
            "x",
        )
        .expect("a write");
        drop(throwaway);
        assert!(!dir.exists());
    }

    #[test]
    fn listing_calls_carry_no_state() {
        let throwaway = Throwaway::new().expect("a folder");
        let mut words: Vec<String> = [
            "check",
            "--tsBuildInfoFile",
            "/home/x/run-1",
            "--incremental",
        ]
        .map(str::to_owned)
        .into();
        stateless(&mut words, &throwaway).expect("words");
        assert!(!words.contains(&"--incremental".to_owned()));
        assert!(named(&words));
        assert_eq!(words[2], throwaway.file().to_str().expect("UTF-8"));
        assert!(!named(&[
            "check".to_owned(),
            "--tsBuildInfoFile".to_owned(),
            UNSET.to_owned()
        ]));
    }
}
