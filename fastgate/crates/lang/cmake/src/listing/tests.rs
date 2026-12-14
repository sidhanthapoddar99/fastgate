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

#[test]
fn ctest_is_given_the_numbers_of_the_chosen_tests() {
    let tests = tests();
    let numbers = |filter: Filter| tests.numbers(&tests.chosen(Some(&filter)));
    assert_eq!(numbers(Filter::Holds("style".into())), "0,0,0,2,4\n");
    let one = Filter::Case(CaseId("ctest missing".into()));
    assert_eq!(numbers(one), "0,0,0,3\n");
    assert!(
        tests
            .chosen(Some(&Filter::Holds("nothing".into())))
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
