//! A launcher's proof that its run Job emptied. The launcher writes it once the kernel counted no
//! process in the Job while the launcher still held the Job's only handle. No process can join a
//! Job then: none is left in it to start one, and no other handle can add one. So a reader that
//! finds the launcher dead and this proof written by that same launcher knows the Job is empty,
//! and need not wait out the grace a Job that no longer opens otherwise gets.

use fastgate_base::process::{Birth, Identity};
use std::path::Path;

/// The proof's one line: the launcher's process ID and creation time.
fn line(launcher: &Identity) -> Result<String, String> {
    match launcher.birth {
        Birth::Windows { creation } => Ok(format!("emptied {} {creation}\n", launcher.pid)),
        _ => Err(format!("process {} has no Windows birth", launcher.pid)),
    }
}

/// Whether `text` is the proof written by `launcher`, and by no other process.
pub fn names(text: &str, launcher: &Identity) -> bool {
    line(launcher).is_ok_and(|line| text == line)
}

/// Whether `file` holds the proof written by `launcher`. A file that is missing or unreadable is
/// no proof, so the reader waits out the grace instead.
pub fn read_for(file: &Path, launcher: &Identity) -> bool {
    std::fs::read_to_string(file).is_ok_and(|text| names(&text, launcher))
}

/// Writes the proof for `launcher` to `file`, making its folder when it is missing.
pub fn write(file: &Path, launcher: &Identity) -> Result<(), String> {
    let line = line(launcher)?;
    // A proof lost to a power cut costs a reader only the grace: the Job ended with that boot.
    if let Some(folder) = file.parent() {
        let _durability =
            fastgate_base::fs::atomic::create_dir(folder).map_err(|d| d.cause.clone())?;
    }
    fastgate_base::fs::atomic::write(file, line.as_bytes())
        .map(drop)
        .map_err(|d| d.cause.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launcher(pid: u32, creation: u64) -> Identity {
        Identity {
            pid,
            birth: Birth::Windows { creation },
        }
    }

    #[test]
    fn only_the_launcher_that_wrote_the_proof_is_named_by_it() {
        let dir = tempfile::tempdir().expect("a folder");
        let file = dir.path().join("launch").join("proof");
        write(&file, &launcher(4242, 7)).expect("written");
        assert!(read_for(&file, &launcher(4242, 7)));
        assert!(!read_for(&file, &launcher(4242, 8)), "a reused process ID");
        assert!(!read_for(&file, &launcher(4243, 7)));
    }

    #[test]
    fn a_missing_or_foreign_file_is_no_proof() {
        let dir = tempfile::tempdir().expect("a folder");
        let file = dir.path().join("proof");
        assert!(!read_for(&file, &launcher(1, 1)));
        std::fs::write(&file, "emptied 1 1\nmore\n").expect("written");
        assert!(!read_for(&file, &launcher(1, 1)));
        std::fs::write(&file, "emptied 1 1").expect("written");
        assert!(!read_for(&file, &launcher(1, 1)), "a line cut short");
    }

    #[test]
    fn a_launcher_with_no_windows_birth_writes_no_proof() {
        let dir = tempfile::tempdir().expect("a folder");
        let other = Identity {
            pid: 9,
            birth: Birth::Darwin {
                start_sec: 1,
                start_usec: 2,
            },
        };
        assert!(write(&dir.path().join("proof"), &other).is_err());
    }
}
