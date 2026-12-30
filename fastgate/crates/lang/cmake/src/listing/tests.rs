use super::*;

fn tests() -> Tests {
    let list = r#"{"kind": "ctestInfo", "tests": [
        {"name": "parse", "command": ["/b/sub/unit tests.exe", "--parse"]},
        {"name": "style", "command": ["/usr/bin/python3", "style.py"]},
        {"name": "missing"},
        {"name": "style", "command": ["/usr/bin/python3", "other.py"]}]}"#;
    Tests::read(list, Path::new("/b")).expect("a list")
}

#[test]
fn a_case_is_named_by_its_program_and_its_test() {
    let ids: Vec<String> = tests().ids().into_iter().map(|id| id.0).collect();
    assert_eq!(
        ids,
        [
            "unit_tests parse",
            "ctest style",
            "ctest missing",
            "ctest style [#2]"
        ]
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_ctest_program_matches_the_relative_name_from_the_build_folder() {
    let dir = Path::new("/build");
    let list = r#"{"kind":"ctestInfo","tests":[
        {"name":"parse","command":["/build/bin//./unit tests"]},
        {"name":"script","command":["/usr/bin/python3"]}
    ]}"#;
    let tests = Tests::read(list, dir).unwrap();
    let names: Vec<_> = tests
        .programs(dir)
        .into_iter()
        .map(|path| crate::slashed(path.strip_prefix(dir).unwrap()).unwrap())
        .collect();
    assert_eq!(names, ["bin/unit tests"]);
    assert_eq!(crate::slashed(dir.strip_prefix(dir).unwrap()).unwrap(), "");
}

#[test]
fn ctest_is_given_the_numbers_of_the_chosen_tests() {
    let tests = tests();
    let numbers = |filter: Filter| tests.numbers(&tests.chosen(Some(&filter)));
    assert_eq!(numbers(Filter::Holds(vec!["style".into()])), "0,0,0,2,4\n");
    let one = Filter::Case(CaseId("ctest missing".into()));
    assert_eq!(numbers(one), "0,0,0,3\n");
    assert!(
        tests
            .chosen(Some(&Filter::Holds(vec!["nothing".into()])))
            .is_empty()
    );
}

/// `write` sets up for `read` and `count`, and `drop` cleans up after them.
const FIXTURE: &str = r#"{"kind": "ctestInfo", "tests": [
    {"name": "write", "properties": [{"name": "FIXTURES_SETUP", "value": ["data"]}]},
    {"name": "read", "properties": [{"name": "DEPENDS", "value": ["write"]}]},
    {"name": "count", "properties": [{"name": "DEPENDS", "value": ["first", "write"]}]},
    {"name": "drop", "properties": [{"name": "DEPENDS", "value": ["count", "read"]}]},
    {"name": "first"},
    {"name": "lone", "properties": [{"name": "RUN_SERIAL", "value": true}]},
    {"name": "twin", "command": ["/b/one"]},
    {"name": "twin", "command": ["/b/two"]}]}"#;

#[test]
fn a_test_takes_the_ones_that_need_its_call_along() {
    let tests = Tests::read(FIXTURE, Path::new("/b")).expect("a list");
    let bound = |text: &str| {
        let filter = Filter::Case(CaseId(text.into()));
        let bound = tests.with_bound(tests.chosen(Some(&filter)));
        let names = bound.into_iter().map(|id| id.0.replace("ctest ", ""));
        names.collect::<Vec<_>>().join(" ")
    };
    assert_eq!(bound("ctest lone"), "lone");
    // The clean-up comes along, and the set-up stays for the other reader.
    assert_eq!(bound("ctest read"), "drop read");
    assert_eq!(bound("ctest write"), "count drop read write");
    // What runs before it and is no set-up stays with the others.
    assert_eq!(bound("ctest count"), "count drop");
    assert_eq!(bound("one twin"), "one twin two twin");
    let readers = tests.chosen(None).into_iter();
    let readers = readers.filter(|id| id.0 == "ctest read" || id.0 == "ctest count");
    assert_eq!(tests.with_bound(readers.collect()).len(), 4);
}

#[test]
fn only_a_test_with_another_beside_it_and_a_name_of_its_own_may_clash() {
    let tests = Tests::read(FIXTURE, Path::new("/b")).expect("a list");
    let may = |id: &str| tests.may_clash(&CaseId(id.into()));
    assert!(may("ctest read"));
    assert!(!may("ctest lone"));
    assert!(!may("one twin"));
}

#[test]
fn another_tools_text_is_no_list() {
    for text in ["", "{}", r#"{"kind": "cmake", "tests": []}"#] {
        assert!(Tests::read(text, Path::new("/b")).is_err(), "{text}");
    }
}

#[test]
fn tests_apart_overlap_the_others_only_when_they_share_no_lock_fixture_or_order() {
    let list = r#"{"kind": "ctestInfo", "tests": [
        {"name": "a", "command": ["/b/t", "a"]},
        {"name": "b", "command": ["/b/t", "b"]},
        {"name": "serial", "command": ["/b/t", "s"], "properties": [{"name": "RUN_SERIAL", "value": true}]},
        {"name": "lock1", "command": ["/b/t", "l1"], "properties": [{"name": "RESOURCE_LOCK", "value": ["disk"]}]},
        {"name": "lock2", "command": ["/b/t", "l2"], "properties": [{"name": "RESOURCE_LOCK", "value": ["disk"]}]},
        {"name": "fix1", "command": ["/b/t", "f1"], "properties": [{"name": "FIXTURES_REQUIRED", "value": ["db"]}]},
        {"name": "fix2", "command": ["/b/t", "f2"], "properties": [{"name": "FIXTURES_REQUIRED", "value": ["db"]}]},
        {"name": "later", "command": ["/b/t", "z"], "properties": [{"name": "DEPENDS", "value": ["b"]}]}]}"#;
    let tests = Tests::read(list, Path::new("/b")).expect("a list");
    let ids = tests.ids();
    let id = |name: &str| {
        ids.iter()
            .find(|id| id.0 == format!("t {name}"))
            .expect("a test")
    };
    let overlap = |apart: &[&str], beside: &[&str]| {
        let set = |names: &[&str]| names.iter().map(|name| id(name)).collect::<BTreeSet<_>>();
        tests.may_overlap(&set(apart), &set(beside))
    };
    assert!(overlap(&["a"], &["b", "lock1", "fix1"]));
    assert!(overlap(&["lock1", "fix1"], &["a", "b"]));
    assert!(!overlap(&["a"], &["b", "serial"]));
    assert!(!overlap(&["serial"], &["a"]));
    assert!(!overlap(&["lock1"], &["lock2"]));
    assert!(!overlap(&["fix1"], &["fix2"]));
    assert!(!overlap(&["later"], &["b"]));
    assert!(!overlap(&["b"], &["later"]));
}

#[test]
fn tests_apart_overlap_none_that_ctest_adds_or_spreads_over_the_machine() {
    let list = r#"{"kind": "ctestInfo", "tests": [
        {"name": "a", "command": ["/b/t", "a"]},
        {"name": "port", "command": ["/b/t", "p"], "properties": [{"name": "RESOURCE_LOCK", "value": ["port"]}]},
        {"name": "start", "command": ["/b/t", "s"], "properties": [{"name": "FIXTURES_SETUP", "value": ["pg"]}, {"name": "RESOURCE_LOCK", "value": ["port"]}]},
        {"name": "warm", "command": ["/b/t", "w"], "properties": [{"name": "FIXTURES_SETUP", "value": ["cache"]}, {"name": "FIXTURES_REQUIRED", "value": ["pg"]}]},
        {"name": "stop", "command": ["/b/t", "x"], "properties": [{"name": "FIXTURES_CLEANUP", "value": ["net"]}, {"name": "RUN_SERIAL", "value": true}]},
        {"name": "needs_pg", "command": ["/b/t", "n1"], "properties": [{"name": "FIXTURES_REQUIRED", "value": ["pg"]}]},
        {"name": "needs_cache", "command": ["/b/t", "n2"], "properties": [{"name": "FIXTURES_REQUIRED", "value": ["cache"]}]},
        {"name": "needs_net", "command": ["/b/t", "n3"], "properties": [{"name": "FIXTURES_REQUIRED", "value": ["net"]}]},
        {"name": "gpu", "command": ["/b/t", "g"], "properties": [{"name": "RESOURCE_GROUPS", "value": ["gpus:1"]}]},
        {"name": "wide", "command": ["/b/t", "w4"], "properties": [{"name": "PROCESSORS", "value": 4}]},
        {"name": "one", "command": ["/b/t", "o"], "properties": [{"name": "PROCESSORS", "value": 1}]}]}"#;
    let tests = Tests::read(list, Path::new("/b")).expect("a list");
    let ids = tests.ids();
    let id = |name: &str| {
        ids.iter()
            .find(|id| id.0 == format!("t {name}"))
            .expect(name)
    };
    let overlap = |apart: &[&str], beside: &[&str]| {
        let set = |names: &[&str]| names.iter().map(|name| id(name)).collect::<BTreeSet<_>>();
        tests.may_overlap(&set(apart), &set(beside))
    };
    assert!(overlap(&["needs_pg"], &["a"]));
    assert!(overlap(&["a"], &["one"]));
    // CTest adds the set-up of `pg`, which locks `port`, and the set-up of a set-up's fixture.
    assert!(!overlap(&["needs_pg"], &["port"]));
    assert!(!overlap(&["port"], &["needs_cache"]));
    // and a clean-up that runs alone.
    assert!(!overlap(&["needs_net"], &["a"]));
    // Each call would take every resource and every core for itself.
    assert!(!overlap(&["gpu"], &["a"]));
    assert!(!overlap(&["a"], &["wide"]));
}

#[test]
fn a_test_that_needs_one_outside_the_second_attempt_is_known() {
    let list = r#"{"kind": "ctestInfo", "tests": [
        {"name": "a", "command": ["/b/t", "a"], "properties": [{"name": "WORKING_DIRECTORY", "value": "/b/tests"}]},
        {"name": "b", "command": ["/b/t", "b"]},
        {"name": "start", "command": ["/b/t", "s"], "properties": [{"name": "FIXTURES_SETUP", "value": ["pg"]}]},
        {"name": "later", "command": ["/b/t", "z"], "properties": [{"name": "DEPENDS", "value": ["b"]}]},
        {"name": "needs", "command": ["/b/t", "n"], "properties": [{"name": "FIXTURES_REQUIRED", "value": ["pg"]}]}]}"#;
    let tests = Tests::read(list, Path::new("/b")).expect("a list");
    let ids = tests.ids();
    let id = |name: &str| {
        ids.iter()
            .find(|id| id.0 == format!("t {name}"))
            .expect(name)
    };
    let needs = |names: &[&str]| {
        let set: BTreeSet<_> = names.iter().map(|name| id(name)).collect();
        tests.needs_others(&set)
    };
    assert!(!needs(&["a", "b"]));
    assert!(!needs(&["later", "b"]));
    assert!(needs(&["later"]));
    assert!(needs(&["needs"]));
    assert!(!needs(&["needs", "start"]));
    assert_eq!(tests.folder(id("a")), Some(PathBuf::from("/b/tests")));
    assert_eq!(tests.folder(id("b")), None);
}

#[cfg(target_os = "linux")]
#[test]
fn program_rechecks_do_not_group_tests_that_claim_slots_or_an_exclusive_resource() {
    let list = r#"{"kind":"ctestInfo","tests":[
        {"name":"free"},
        {"name":"serial","properties":[{"name":"RUN_SERIAL","value":true}]},
        {"name":"locked","properties":[{"name":"RESOURCE_LOCK","value":["port"]}]},
        {"name":"gpu","properties":[{"name":"RESOURCE_GROUPS","value":["gpus:1"]}]},
        {"name":"slots","properties":[{"name":"PROCESSORS","value":2}]}
    ]}"#;
    let tests = Tests::read(list, Path::new("/b")).unwrap();
    let restricted = tests.restricted();
    let eligible: Vec<_> = tests
        .ids()
        .iter()
        .map(|id| !restricted.contains(id))
        .collect();
    assert_eq!(eligible, [true, false, false, false, false]);
}
