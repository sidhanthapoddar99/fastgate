use super::*;
use std::fs;

#[test]
fn directory_entry_churn_between_passes_matters_for_uncovered_questions() {
    let runtime = std::env::var_os("FG_TEST_RUNTIME").expect("fixture runtime");
    fs::create_dir_all(&runtime).unwrap();
    let temp = tempfile::tempdir_in(runtime).unwrap();
    let path = temp.path().canonicalize().unwrap();
    let name = Path::new("debug");
    fs::create_dir(path.join(name)).unwrap();
    let root = Root::pin(&path).unwrap();
    let before = root.stat(name).unwrap();
    let sample = Coarse::from_nanos(i64::MAX);
    let stable = Ask::STABLE_DIRECTORY | Ask::EXISTS | Ask::ENTER;
    let listing = stable | Ask::LIST;
    let ordinary = Ask::EXISTS | Ask::ENTER | Ask::READ;
    let mut directory = Observation::read(&root, name, stable, Ok(before), sample).unwrap();
    let mut listed = Observation::read(&root, name, listing, Ok(before), sample).unwrap();
    let mut read = Observation::read(&root, name, ordinary, Ok(before), sample).unwrap();

    fs::create_dir(path.join(name).join("child")).unwrap();
    let after = root.stat(name).unwrap();
    assert_ne!(before, after);
    directory.confirm(&root, name, stable, Ok(after)).unwrap();
    assert!(matches!(
        listed.confirm(&root, name, listing, Ok(after)),
        Err(Failure::Moved)
    ));
    assert!(matches!(
        read.confirm(&root, name, ordinary, Ok(after)),
        Err(Failure::Moved)
    ));
}
