//! An input whose path resolves to nothing is recorded as absent, and every later look checks the
//! path itself again. Its folder is not observed: a build that makes its output folder beside an
//! absent optional config, or a tool that updates itself in a search folder beside an absent
//! candidate, leaves the input absent, so neither may refuse a pass.
//!
//! An input that appears is a change at the next look that still finds it. One that appears and is
//! gone again before that look is not seen, as with a file that comes and goes in a folder a glob
//! lists.

use super::{Revision, Snapshot, missing_digest};
use fastgate_base::fs::file;
use std::{fs, io, path::Path};

/// The snapshot of `path`, which resolved to nothing. Absent means the path's own entry is not
/// there. A link with no target, including a Windows junction or other reparse point, is an entry, so it keeps the link's own revision and a link
/// swapped during a command is seen. Any other entry appeared after the path was resolved, and
/// that, like every error other than `NotFound`, is an error, so nothing is taken as absent
/// unless the path itself is.
pub(super) fn snapshot(path: &Path) -> io::Result<Snapshot> {
    let revision = match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
        Ok(meta) if file::is_link(&meta) => Some(Revision::from_path(path, &meta)?),
        Ok(_) => return Err(io::Error::other("input appeared while it was checked")),
    };
    Ok(Snapshot {
        digest: missing_digest(),
        revision,
        memo: None,
    })
}

#[cfg(test)]
mod tests {
    use super::super::{InputKind, capture};
    use std::fs;

    #[test]
    fn an_absent_input_is_checked_by_its_own_path_not_its_folder() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fastgate_base::path::canonical(fixture.path()).unwrap();
        for path in [root.join("absent"), root.join("missing/folder/absent")] {
            let look = || capture(&root, &path, InputKind::Content).unwrap();
            let before = look();
            assert_eq!(before.revision, None);
            fs::create_dir_all(root.join("target/debug")).unwrap();
            fs::create_dir_all(root.join("missing/folder/beside")).unwrap();
            fs::write(root.join("sibling"), "made during the command").unwrap();
            assert!(before.same_input(&look()), "{path:?}");

            fs::write(&path, "").unwrap();
            assert_ne!(look().digest, before.digest, "{path:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_with_no_target_is_observed_by_the_link_itself() {
        use std::os::unix::fs::symlink;

        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let link = root.join("link");
        symlink("nowhere", &link).unwrap();
        let look = || capture(&root, &link, InputKind::Content).unwrap();
        let before = look();
        assert!(before.revision.is_some());
        fs::create_dir(root.join("beside")).unwrap();
        assert!(before.same_input(&look()));

        fs::rename(&link, root.join("old")).unwrap();
        symlink("elsewhere", &link).unwrap();
        let swapped = look();
        assert_eq!(swapped.digest, before.digest);
        assert!(!before.same_input(&swapped));

        fs::write(root.join("elsewhere"), "target").unwrap();
        assert_ne!(look().digest, before.digest);
    }

    #[test]
    fn an_entry_that_appeared_after_the_resolve_is_an_error_not_absent() {
        let fixture = tempfile::tempdir().unwrap();
        let file = fixture.path().join("appeared");
        fs::write(&file, "").unwrap();
        assert!(super::snapshot(&file).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_path_that_cannot_be_looked_up_is_an_error_not_absent() {
        use std::os::unix::fs::PermissionsExt;

        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let locked = root.join("locked");
        fs::create_dir(&locked).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let checked = capture(&root, &locked.join("absent"), InputKind::Content);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        // Root searches any folder, so it looks past the lock and finds the path absent.
        if !rustix::process::geteuid().is_root() {
            assert!(checked.is_err());
        }
    }
}
