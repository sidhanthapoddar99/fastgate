//! Shared outputs belong to one scratch run until its producer tree is known to be gone.

use super::place::{Replace, place, unnamed};
use super::{BootId, RootLock, Scratch, cannot, lock_file, open_run, runtime_root};
use super::{scratch_runtime, sweep_run};
use nix::fcntl::{Flock, FlockArg};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

const LOCK: &str = ".shared-outputs.lock";
const OWNER: &str = ".shared-outputs.owner";

enum Owner {
    Free,
    Run(String),
}

impl Scratch {
    /// Take the account lock and give its outputs to this run after retiring the previous owner.
    pub fn lock_shared_outputs(&self) -> fast_gate_diag::Result<Flock<File>> {
        let root = scratch_runtime()
            .and_then(|runtime| runtime_root(&runtime))
            .map_err(cannot)?;
        if self.path.parent() != Some(root.as_path()) {
            return Err(cannot(io::Error::other(
                "shared step outputs need scratch in the account runtime",
            )));
        }
        let run = self.path.file_name().and_then(|name| name.to_str());
        let run = run
            .filter(|run| valid_name(run))
            .ok_or_else(|| cannot(io::Error::other("invalid shared output owner")))?;
        let file = lock_file(&root.join(LOCK)).map_err(cannot)?;
        verify(&file).map_err(cannot)?;
        let guard = Flock::lock(file, FlockArg::LockExclusiveNonblock).map_err(|(_, error)| {
            cannot(io::Error::other(format!(
                "shared step outputs could not be locked: {error}"
            )))
        })?;
        Owner::read(&root)
            .and_then(|owner| owner.transfer(&root, run))
            .map_err(cannot)?;
        Ok(guard)
    }
}

impl Owner {
    fn read(root: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(root.join(OWNER));
        let file = match file {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Self::Free),
            result => result?,
        };
        verify(&file)?;
        let mut run = String::new();
        file.take(256).read_to_string(&mut run)?;
        if !valid_name(&run) {
            return Err(io::Error::other("invalid shared output owner record"));
        }
        Ok(Self::Run(run))
    }

    /// The only writer of the owner record. An interrupted transfer leaves the old owner intact.
    fn transfer(self, root: &Path, run: &str) -> io::Result<()> {
        let serial = RootLock::take(root)?;
        if let Self::Run(previous) = self {
            let scratch = root.join(&previous);
            match scratch.symlink_metadata() {
                Ok(meta) if meta.is_dir() => {
                    sweep_run(
                        &scratch,
                        &BootId::current(),
                        &mut super::Kept::default(),
                        open_run,
                    )?;
                    match scratch.symlink_metadata() {
                        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                        Err(e) => return Err(e),
                        Ok(_) => return Err(still_owned(&previous)),
                    }
                }
                Ok(_) => return Err(still_owned(&previous)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        place(
            &serial,
            root,
            &root.join(OWNER),
            Replace::Whole,
            unnamed,
            |file| file.write_all(run.as_bytes()),
        )
    }
}

fn still_owned(previous: &str) -> io::Error {
    io::Error::other(format!(
        "shared step outputs still belong to run `{previous}`; its retirement could not be verified"
    ))
}

fn valid_name(run: &str) -> bool {
    !run.is_empty()
        && run.len() <= 128
        && run
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn verify(file: &File) -> io::Result<()> {
    let meta = file.metadata()?;
    if meta.is_file()
        && meta.uid() == rustix::process::geteuid().as_raw()
        && meta.mode() & 0o777 == 0o600
        && meta.nlink() == 1
    {
        Ok(())
    } else {
        Err(io::Error::other(
            "shared output ownership needs a private file",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::place::confine::confined;
    use landlock::AccessFs;
    use std::fs;

    /// A policy that refuses reads under the root, as an outside confinement may, cannot strand a
    /// temporary file of the owner record: the record is written into a file opened only for
    /// writing.
    #[test]
    fn a_transfer_under_a_policy_that_refuses_reads_leaves_only_the_record() {
        for handled in [AccessFs::ReadFile, AccessFs::WriteFile] {
            let dir = tempfile::tempdir_in("/dev/shm").expect("scratch root");
            let root = dir.path().to_path_buf();
            let placed = confined(&root.clone(), handled.into(), move || {
                Owner::Free.transfer(&root, "first")
            });
            let mut names: Vec<String> = fs::read_dir(dir.path())
                .expect("root")
                .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            let want: &[&str] = match placed {
                Ok(()) => &[".shared-outputs.owner", ".sweep-lock"],
                Err(_) => &[".sweep-lock"],
            };
            assert_eq!(names, want, "{handled:?}: {placed:?}");
        }
        let dir = tempfile::tempdir_in("/dev/shm").expect("scratch root");
        let root = dir.path().to_path_buf();
        confined(&root.clone(), AccessFs::ReadFile.into(), move || {
            Owner::Free.transfer(&root, "first")
        })
        .expect("a policy that refuses reads leaves writing alone");
        let record = fs::read_to_string(dir.path().join(OWNER)).expect("the record");
        assert_eq!(record, "first");
    }

    #[test]
    fn ownership_moves_only_after_the_previous_scratch_retires() {
        let dir = tempfile::tempdir().expect("scratch root");
        let root = dir.path();
        Owner::read(root).unwrap().transfer(root, "first").unwrap();
        let previous = root.join("first");
        fs::create_dir(&previous).expect("previous scratch");
        fs::write(previous.join(".fastgate-claim"), "").unwrap();
        fs::write(previous.join("scope"), "invalid scope").unwrap();
        let error = Owner::read(root)
            .unwrap()
            .transfer(root, "second")
            .unwrap_err();
        assert!(error.to_string().contains("still belong to run `first`"));
        assert_eq!(fs::read_to_string(root.join(OWNER)).unwrap(), "first");
        fs::remove_file(previous.join("scope")).unwrap();
        Owner::read(root).unwrap().transfer(root, "second").unwrap();
        assert!(!previous.exists());
        assert_eq!(fs::read_to_string(root.join(OWNER)).unwrap(), "second");
    }
}
