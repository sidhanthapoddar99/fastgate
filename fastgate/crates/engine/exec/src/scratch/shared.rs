//! Shared outputs belong to one scratch run until its producer tree is known to be gone.

use super::place::{Replace, place, unnamed};
use super::{RootLock, Scratch, cannot, claim, lock_file, runtime_root, scratch_runtime};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

const LOCK: &str = ".shared-outputs.lock";
const OWNER: &str = ".shared-outputs.owner";

/// Keeps ordinary shared prepare outputs leased until the target finishes.
pub struct SharedOutputLock {
    _lock: super::lock::ScratchLock,
}

enum Owner {
    Free,
    Run(String),
}

impl Scratch {
    /// Take the account lock and give its outputs to this run after retiring the previous owner.
    pub fn lock_shared_outputs(&self) -> fastgate_diag::Result<SharedOutputLock> {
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
        let lock =
            super::lock::ScratchLock::take(file, super::lock::LockWait::Try).map_err(|why| {
                cannot(io::Error::other(format!(
                    "shared step outputs could not be locked: {why}"
                )))
            })?;
        Owner::read(&root)
            .and_then(|owner| owner.transfer(&root, run))
            .map_err(cannot)?;
        Ok(SharedOutputLock { _lock: lock })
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
        // The previous owner's scratch leaves only through the root sweep, which retires it once
        // its producer tree is proved gone; until then its outputs stay its own.
        if let Self::Run(previous) = self {
            let folder = root.join(&previous);
            match folder.symlink_metadata() {
                Ok(_) => return Err(still_owned(&folder, &previous)?),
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

/// The sweep retires only a folder with a claim marker beside it, so a folder without one would
/// hold the outputs forever: that case names the folder, which can only be removed by hand.
fn still_owned(folder: &Path, previous: &str) -> io::Result<io::Error> {
    match claim::marker(folder)?.symlink_metadata() {
        Ok(_) => Ok(io::Error::other(format!(
            "shared step outputs still belong to run `{previous}`; its retirement could not be verified"
        ))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(io::Error::other(format!(
            "shared step outputs still belong to run `{previous}`, whose scratch folder {} has no \
             retirement marker, so no sweep will retire it; remove that folder by hand",
            folder.display()
        ))),
        Err(e) => Err(e),
    }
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
    use std::fs;

    #[test]
    fn ownership_moves_only_after_the_previous_scratch_retires() {
        let dir = tempfile::tempdir().expect("scratch root");
        let root = dir.path();
        Owner::read(root).unwrap().transfer(root, "first").unwrap();
        let previous = root.join("first");
        fs::create_dir(&previous).expect("previous scratch");
        let marker = claim::marker(&previous).unwrap();
        fs::write(&marker, "").expect("claim marker");
        let error = Owner::read(root)
            .unwrap()
            .transfer(root, "second")
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "shared step outputs still belong to run `first`; its retirement could not be verified"
        );
        assert_eq!(fs::read_to_string(root.join(OWNER)).unwrap(), "first");
        fs::remove_dir(&previous).expect("the sweep retired the previous scratch");
        fs::remove_file(&marker).expect("the sweep released the claim");
        Owner::read(root).unwrap().transfer(root, "second").unwrap();
        assert_eq!(fs::read_to_string(root.join(OWNER)).unwrap(), "second");
    }

    #[test]
    fn an_owner_folder_with_no_marker_is_named_for_removal_by_hand() {
        let dir = tempfile::tempdir().expect("scratch root");
        let root = dir.path();
        Owner::read(root).unwrap().transfer(root, "first").unwrap();
        let previous = root.join("first");
        fs::create_dir(&previous).expect("scratch from before claim markers");
        let error = Owner::read(root)
            .unwrap()
            .transfer(root, "second")
            .unwrap_err()
            .to_string();
        assert!(error.contains("still belong to run `first`"), "{error}");
        assert!(error.contains(&previous.display().to_string()), "{error}");
        assert!(error.contains("no retirement marker"), "{error}");
        assert!(error.contains("remove that folder by hand"), "{error}");
        assert_eq!(fs::read_to_string(root.join(OWNER)).unwrap(), "first");
    }
}
