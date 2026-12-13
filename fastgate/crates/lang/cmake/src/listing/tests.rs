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
    let chosen = |filter: Filter| tests.selection(&filter).map(|[_, numbers]| numbers);
    assert_eq!(
        chosen(Filter::Holds("style".into())).as_deref(),
        Some("0,0,0,2,4")
    );
    let one = Filter::Case(CaseId("ctest missing".into()));
    assert_eq!(chosen(one).as_deref(), Some("0,0,0,3"));
    assert_eq!(chosen(Filter::Holds("nothing".into())), None);
}

#[test]
fn another_tools_text_is_no_list() {
    for text in ["", "{}", r#"{"kind": "cmake", "tests": []}"#] {
        assert!(Tests::read(text, Path::new("/b")).is_err(), "{text}");
    }
}
