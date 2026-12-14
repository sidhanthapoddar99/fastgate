use super::{PROJECT_FILE, publish};

/// Both started while there was no file, so the check at the start stopped neither.
#[test]
fn the_second_of_two_writers_leaves_the_first_ones_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(PROJECT_FILE);
    assert!(publish(&path, "first").is_ok());
    let Err(refused) = publish(&path, "second") else {
        panic!("the second writer must be refused");
    };
    assert_eq!(refused.exit_code(), 2);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "first");
}
