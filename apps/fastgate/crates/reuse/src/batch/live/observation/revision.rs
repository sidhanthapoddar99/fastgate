//! Witness a runtime input across work that runs between two live answer cuts.

use super::Stat;
use fastgate_answer::{Coarse, Refused, Root, Stamp, shared_temp_traversal};
use fastgate_tree::{Ask, Digest};
use rustix::io::Errno;
use std::path::Path;

pub(super) fn read(
    root: &Root,
    path: &Path,
    ask: Ask,
    stat: Stat,
    sampled: Coarse,
) -> Option<Digest> {
    if root.file_system().operational_reason().is_some() {
        return None;
    }
    match stat {
        Ok(stamp) if shared_temp_traversal(root.path(), path, ask).is_some() => {
            // Observation verifies the root-owned anchor and its protected parents.
            // Writes to independently named children cannot replace this traversal.
            Some(shared_temp_revision(stamp))
        }
        Ok(stamp) if stamp.settled(sampled) => {
            let observed = [root.stamp().to_bytes(), stamp.to_bytes()];
            Some(Digest::of(observed.as_flattened()))
        }
        Err(Refused::Errno(
            errno @ (Errno::NOENT | Errno::ACCESS | Errno::NOTDIR | Errno::NAMETOOLONG),
        )) => negative_revision(root, path, errno, sampled),
        _ => None,
    }
}

fn negative_revision(root: &Root, path: &Path, errno: Errno, sampled: Coarse) -> Option<Digest> {
    for ancestor in path.ancestors().skip(1) {
        match root.stat(ancestor) {
            Ok(stamp) if stamp.settled(sampled) => {
                let path = ancestor.as_os_str().as_encoded_bytes();
                let mut revision = Vec::with_capacity(164 + path.len());
                revision.extend_from_slice(&errno.raw_os_error().to_le_bytes());
                revision.extend_from_slice(&root.stamp().to_bytes());
                revision.extend_from_slice(&stamp.to_bytes());
                revision.extend_from_slice(path);
                return Some(Digest::of(&revision));
            }
            Err(Refused::Errno(
                Errno::NOENT | Errno::ACCESS | Errno::NOTDIR | Errno::NAMETOOLONG,
            )) => {}
            _ => return None,
        }
    }
    None
}

fn shared_temp_revision(stamp: Stamp) -> Digest {
    let mut revision = Vec::with_capacity(48);
    revision.extend_from_slice(&stamp.mount().to_le_bytes());
    revision.extend_from_slice(&stamp.inode().to_le_bytes());
    revision.extend_from_slice(&stamp.born().to_le_bytes());
    revision.extend_from_slice(&stamp.mode().to_le_bytes());
    revision.extend_from_slice(&stamp.uid().to_le_bytes());
    revision.extend_from_slice(&stamp.gid().to_le_bytes());
    Digest::of(&revision)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{Duration, Instant},
    };

    #[test]
    fn creating_then_removing_an_absent_name_changes_the_parent_revision() {
        let scratch = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fixture-runtime");
        fs::create_dir_all(&scratch).unwrap();
        let fixture = tempfile::tempdir_in(scratch).unwrap();
        fs::create_dir(fixture.path().join("parent")).unwrap();
        let absent = Path::new("parent/missing");
        let before = missing_at(fixture.path(), absent);
        fs::write(fixture.path().join(absent), b"temporary input").unwrap();
        fs::remove_file(fixture.path().join(absent)).unwrap();
        assert_ne!(before, missing_at(fixture.path(), absent));
    }

    fn missing_at(root: &Path, absent: &Path) -> Digest {
        let root = Root::pin(&root.canonicalize().unwrap()).unwrap();
        let stamp = root.stat(absent.parent().unwrap()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !stamp.settled(Coarse::now()) {
            assert!(Instant::now() < deadline, "the parent stamp did not settle");
            std::thread::yield_now();
        }
        read(&root, absent, Ask::EXISTS, root.stat(absent), Coarse::now()).unwrap()
    }
}
