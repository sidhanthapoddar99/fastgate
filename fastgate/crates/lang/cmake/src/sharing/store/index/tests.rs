use super::super::clock::now;
use super::*;
use std::time::Duration;

fn later(dir: &Path) -> Time {
    std::thread::sleep(Duration::from_millis(20));
    now(dir).expect("the clock")
}

#[test]
fn a_file_is_hashed_once_while_it_keeps_its_identity() {
    let dir = tempfile::tempdir().expect("a folder");
    let file = dir.path().join("a.h");
    fs::write(&file, "one").expect("a file");
    let moment = later(dir.path());
    let mut index = Index::load(dir.path());
    let (first, _) = index.hash(&file, moment).expect("a hash");
    index.keep(dir.path()).expect("kept");
    fold(dir.path()).expect("a fold");
    let again = Index::load(dir.path());
    assert_eq!(again.known.len(), 1);
    // A new text with the same size is another state of the file.
    fs::write(&file, "two").expect("a new text");
    let mut again = again;
    let (second, _) = again.hash(&file, later(dir.path())).expect("a hash");
    assert_ne!(first, second);
    assert_eq!(second, <Hash>::from(Sha256::digest(b"two")));
}

#[test]
fn files_learned_at_once_are_known_and_one_that_is_gone_says_so_later() {
    let dir = tempfile::tempdir().expect("a folder");
    let paths: Vec<_> = (0..9).map(|at| dir.path().join(format!("{at}"))).collect();
    for (at, path) in paths.iter().enumerate().skip(1) {
        fs::write(path, format!("{at}")).expect("a file");
    }
    let moment = later(dir.path());
    let mut index = Index::load(dir.path());
    let all: Vec<&Path> = paths.iter().map(|path| &**path).collect();
    index.learn(&all, moment, 4);
    assert_eq!((index.known.len(), index.added.len()), (8, 8 * RECORD));
    let (third, _) = index.hash(&paths[3], moment).expect("a hash");
    assert_eq!(third, <Hash>::from(Sha256::digest(b"3")));
    index.learn(&all, moment, 4);
    assert_eq!(index.added.len(), 8 * RECORD, "none is read again");
    assert!(index.hash(&paths[0], moment).is_err());
}

#[test]
fn a_file_written_at_or_after_the_moment_is_not_remembered() {
    let dir = tempfile::tempdir().expect("a folder");
    let moment = now(dir.path()).expect("the clock");
    let file = dir.path().join("a.h");
    fs::write(&file, "new").expect("a file");
    let mut index = Index::load(dir.path());
    index.hash(&file, moment).expect("a hash");
    assert!(index.added.is_empty());
}

#[test]
fn a_torn_or_zeroed_record_is_read_as_none() {
    let dir = tempfile::tempdir().expect("a folder");
    let file = dir.path().join("a.h");
    fs::write(&file, "one").expect("a file");
    let mut index = Index::load(dir.path());
    index.hash(&file, later(dir.path())).expect("a hash");
    let mut bytes = index.added.clone();
    bytes[50] ^= 1;
    bytes.extend_from_slice(&[0; RECORD]);
    fs::write(dir.path().join(ADDED), bytes).expect("records");
    assert!(Index::load(dir.path()).known.is_empty());
}
