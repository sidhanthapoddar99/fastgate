use super::*;

/// The list of the checkout at `root`, whose test `read` waits for `lock`.
fn listed(root: &str, names: &[&str], lock: &str) -> Tests {
    let test = |name: &&str| {
        format!(
            r#"{{"name": "{name}", "command": ["/builds{root}/t"], "properties": [
                {{"name": "RESOURCE_LOCK", "value": ["{lock}"]}},
                {{"name": "WORKING_DIRECTORY", "value": "{root}/data"}}]}}"#
        )
    };
    let tests = names.iter().map(test).collect::<Vec<_>>().join(",");
    let list = format!(r#"{{"kind": "ctestInfo", "tests": [{tests}]}}"#);
    Tests::read(&list, Path::new(&format!("/builds{root}"))).expect("a list")
}

fn load<'a>(folder: &Path, root: &'a str, build: &'a str, tests: &'a Tests) -> Clashes<'a> {
    Clashes::load(
        folder,
        "c",
        tests,
        [Path::new(build), Path::new(root), Path::new("/link")],
    )
}

#[test]
fn a_record_holds_for_every_checkout_until_the_test_changes_or_goes() {
    let folder = tempfile::tempdir().expect("a folder");
    let id = CaseId("t read".into());
    let here = listed("/one", &["read", "write"], "none");
    let mut clashes = load(folder.path(), "/one", "/builds/one", &here);
    clashes.add(&id, Why::Clashes);
    clashes.save().expect("a record");

    let known = |root: &str, names: &[&str], lock: &str| {
        let tests = listed(root, names, lock);
        load(folder.path(), root, &format!("/builds{root}"), &tests).has(&id)
    };
    assert!(known("/one", &["read", "write"], "none"));
    assert!(known("/two", &["read"], "none"));
    assert!(!known("/one", &["read"], "data"));
    assert!(!known("/one", &["write"], "none"));
    // The look alone forgot nothing, and the next run's record does.
    let gone = listed("/one", &["write"], "none");
    load(folder.path(), "/one", "/builds/one", &gone)
        .save()
        .expect("a record");
    assert!(!known("/one", &["read", "write"], "none"));
}

#[test]
fn a_month_old_entry_has_to_show_itself_again() {
    let folder = tempfile::tempdir().expect("a folder");
    let id = CaseId("t read".into());
    let tests = listed("/one", &["read"], "none");
    for (age, known) in [(KEPT - Duration::from_secs(60), true), (KEPT, false)] {
        let mut clashes = load(folder.path(), "/one", "/builds/one", &tests);
        clashes.add(&id, Why::Clashes);
        let entry = clashes.entries.get_mut(&id.0).expect("the entry");
        entry.since = SystemTime::now() - age;
        clashes.save().expect("a record");
        let later = load(folder.path(), "/one", "/builds/one", &tests);
        assert_eq!(later.has(&id), known, "{age:?}");
    }
}

#[test]
fn a_pass_alone_frees_a_test_that_failed_alone_and_no_other() {
    let folder = tempfile::tempdir().expect("a folder");
    let tests = listed("/one", &["read", "write"], "none");
    let (read, write) = (CaseId("t read".into()), CaseId("t write".into()));
    let mut clashes = load(folder.path(), "/one", "/builds/one", &tests);
    clashes.add(&read, Why::Clashes);
    clashes.add(&write, Why::Fails);
    clashes.save().expect("a record");
    let mut clashes = load(folder.path(), "/one", "/builds/one", &tests);
    clashes.passed(&read);
    clashes.passed(&write);
    clashes.save().expect("a record");
    let later = load(folder.path(), "/one", "/builds/one", &tests);
    assert_eq!((later.has(&read), later.has(&write)), (true, false));
}
