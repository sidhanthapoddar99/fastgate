use super::*;

#[test]
fn a_second_attempt_finds_only_the_files_that_were_there_before() {
    let root = tempfile::tempdir().expect("a folder");
    let (build, source) = (root.path().join("build"), root.path().join("source"));
    let tests = build.join("tests");
    for folder in [&tests.join("deep"), &source] {
        fs::create_dir_all(folder).expect("a folder");
    }
    fs::write(tests.join("kept"), "before").expect("a file");
    fs::write(source.join("mine"), "before").expect("a file");
    let before = Before::look(&build, [tests.clone(), source.clone()]);
    fs::write(tests.join("kept"), "changed").expect("a change");
    fs::write(tests.join("half"), "left").expect("a file");
    fs::write(tests.join("deep/key"), "left").expect("a file");
    fs::write(source.join("made"), "left").expect("a file");
    let gone = before.clear(&BTreeSet::from([tests.clone(), source.clone()]));
    let real = fs::canonicalize(&tests).expect("the folder");
    assert_eq!(gone, Ok(vec![real.join("deep/key"), real.join("half")]));
    assert_eq!(
        fs::read_to_string(tests.join("kept")).ok().as_deref(),
        Some("changed")
    );
    // Outside the build folder nothing goes.
    assert!(source.join("made").exists());
}

/// A folder with more entries than the cap, such as a build folder's root, costs no walk on each
/// run, so it keeps what the first call made.
#[test]
fn a_folder_past_the_cap_is_not_looked_at() {
    let root = tempfile::tempdir().expect("a folder");
    let tests = root.path().join("tests");
    fs::create_dir_all(tests.join("objects")).expect("a folder");
    for at in 0..MOST {
        fs::write(tests.join("objects").join(at.to_string()), "").expect("a file");
    }
    let before = Before::look(root.path(), [tests.clone()]);
    fs::write(tests.join("half"), "left").expect("a file");
    assert_eq!(
        before.clear(&BTreeSet::from([tests.clone()])),
        Ok(Vec::new())
    );
    assert!(tests.join("half").exists());
}

#[test]
fn a_folder_not_looked_at_before_loses_nothing() {
    let root = tempfile::tempdir().expect("a folder");
    let tests = root.path().join("tests");
    fs::create_dir_all(&tests).expect("a folder");
    let before = Before::look(root.path(), []);
    fs::write(tests.join("half"), "left").expect("a file");
    assert_eq!(
        before.clear(&BTreeSet::from([tests.clone()])),
        Ok(Vec::new())
    );
    assert!(tests.join("half").exists());
}
