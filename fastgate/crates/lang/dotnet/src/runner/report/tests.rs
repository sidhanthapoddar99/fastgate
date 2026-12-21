use super::{judged, named, place};
use fastgate_run::case::trx::Test;
use fastgate_run::contract::Filter;
use fastgate_run::{CaseId, CaseResult, Reported};

fn test(module: &str, class: &str, name: &str) -> Test {
    Test {
        module: module.to_owned(),
        class: class.to_owned(),
        result: CaseResult::new(CaseId(name.to_owned()), Reported::Passed, None),
    }
}

fn names(tests: Vec<Test>) -> Vec<String> {
    named(tests).into_iter().map(|row| row.id.0).collect()
}

#[test]
fn a_module_gives_its_project_and_its_framework() {
    let framework = |text: &str| Some(text.to_owned());
    for (module, name, at) in [
        (
            "/r/A.Tests/bin/Debug/net8.0/A.Tests.dll",
            "A.Tests",
            framework("net8.0"),
        ),
        (
            "C:\\r\\bin\\Release\\net48\\win-x64\\A.exe",
            "A",
            framework("net48"),
        ),
        (
            "/r/artifacts/bin/A.Tests/release_net10.0/A.Tests.dll",
            "A.Tests",
            framework("net10.0"),
        ),
        (
            "/r/artifacts/bin/A/release_net9.0_linux-x64/A.dll",
            "A",
            framework("net9.0"),
        ),
        (
            "/r/bin/Debug/netcoreapp3.1/A.Core",
            "A.Core",
            framework("netcoreapp3.1"),
        ),
        ("/networks/out/A.dll", "A", None),
    ] {
        assert_eq!(place(module), (name.to_owned(), at), "{module}");
    }
}

#[test]
fn the_framework_is_named_only_where_a_project_ran_on_several() {
    let tests = vec![
        test("/bin/net8.0/A.dll", "N.C", "N.C.One"),
        test("/bin/net9.0/A.dll", "N.C", "N.C.One"),
        test("/bin/net9.0/B.dll", "N.C", "N.C.One"),
    ];
    assert_eq!(
        names(tests),
        ["A[net8.0] N.C.One", "A[net9.0] N.C.One", "B N.C.One"]
    );
}

#[test]
fn a_test_is_named_with_its_class_once() {
    let module = "/bin/net8.0/A.dll";
    let tests = vec![
        test(module, "N.C", "N.C.Adds(x: 1)"),
        test(module, "N.C", "Adds"),
        test(module, "N.C", "adds two numbers"),
        test(module, "N.C", "N.Cats"),
        test(module, "N.C", "Adds"),
    ];
    let said = names(tests);
    let expected = [
        "A N.C.Adds(x: 1)",
        "A N.C.Adds [#1]",
        "A N.C.adds two numbers",
        "A N.C.N.Cats",
        "A N.C.Adds [#2]",
    ];
    assert_eq!(said, expected);
}

#[test]
fn a_skipped_test_counts_only_when_nothing_else_was_asked_for() {
    let row = |name: &str, reported| CaseResult::new(CaseId(name.into()), reported, None);
    let rows = [
        row("A x", Reported::Passed),
        row("A later", Reported::Skipped),
    ];
    let count = |filter: Option<Filter>| judged(&rows, filter.as_ref()).len();
    assert_eq!(count(None), 1);
    assert_eq!(count(Some(Filter::Holds(vec!["x".into()]))), 1);
    assert_eq!(count(Some(Filter::Case(CaseId("A later".into())))), 2);
}
