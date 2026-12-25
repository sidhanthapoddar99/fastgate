//! Test modules that run on Microsoft.Testing.Platform.

use super::*;

const PLATFORM: &str = r#""Microsoft.Testing.Platform/2.0.0":{}"#;

fn project(keys: &str, packages: &str) -> Project {
    let project = Project::new(keys);
    project.sdk("10.0.100");
    let json = r#"{"test":{"runner":"Microsoft.Testing.Platform"}}"#;
    project.sample.write("global.json", json);
    let assets = format!(r#"{{"targets":{{"net10.0":{{{PLATFORM}{packages}}}}}}}"#);
    project.tool("assets", &assets);
    crate::common::commit(project.sample.dir.path(), "the platform");
    project
}

#[test]
fn modules_that_can_write_a_report_are_asked_for_one() {
    for (package, flag) in [
        ("xunit.v3.core.mtp-v2", "--report-xunit-trx"),
        ("Microsoft.Testing.Extensions.TrxReport", "--report-trx"),
    ] {
        let project = project(
            "build-type: Release, flags: ['--coverage']",
            &format!(r#","{package}/2.0.0":{{}}"#),
        );
        project.reports("one", A, &[("Adds", "Passed")]);
        project.ends(0, "Test run summary: Passed!\n  total: 1\n");
        let (doc, exit) = project.run(&[]);
        assert_eq!((exit, counts(&doc)), (0, [1, 0, 0]), "{doc:#}");
        let calls = project.calls();
        assert!(calls[1].starts_with("restore "), "{calls:?}");
        let words: Vec<_> = calls[2].split(' ').collect();
        assert_eq!(words[..2], ["test", "--solution"]);
        assert!(words[2].ends_with("/All.slnx"), "{calls:?}");
        assert_eq!(words[3..5], ["--max-parallel-test-modules", "2"]);
        let own = [flag, "--configuration", "Release", "--coverage"];
        assert_eq!(words[5..], own);

        project.sample.write("A/T.cs", "class T;");
        assert_eq!(project.run(&[]).1, 0);
        let before = project.calls().len();
        assert_eq!(project.run(&[]).1, 0);
        assert_eq!(project.calls().len(), before, "the pass is reused");
        let calls = project.calls();
        let restores = calls.iter().filter(|call| call.starts_with("restore "));
        assert_eq!(restores.count(), 1, "no project changed: {calls:?}");
    }
}

#[test]
fn modules_that_pick_one_file_name_keep_their_reports_apart() {
    let project = project("", r#","xunit.v3.core/2.0.0":{}"#);
    let theirs = "env: { AfterMicrosoftNETSdkTargets: '/their.targets', ";
    project.configure("env: { ", theirs);
    project.reports("A", A, &[("Adds", "Passed")]);
    project.reports("B", "/r/B/bin/Debug/net10.0/B.dll", &[("Adds", "Passed")]);
    project.ends(0, "Test run summary: Passed!\n  total: 2\n");
    let (doc, exit) = project.run(&[]);
    assert_eq!((exit, counts(&doc)), (0, [2, 0, 0]), "{doc:#}");
    let files = project.saw("AfterMicrosoftNETSdkTargets").expect("a file");
    assert!(files.ends_with("reports.targets;/their.targets"), "{files}");
    assert_eq!(
        project.told("targets-year"),
        "1970\n",
        "or MSBuild compiles again"
    );

    project.tool("own-targets", "");
    project.sample.write("A/T.cs", "class T;");
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 3, "{doc:#}");
    says(&doc, "2 tests ran, and the reports hold 0");
}

/// In strict mode the tests get none of fastgate's own variables, so no file that fastgate's own
/// variable names joins the ones the SDK reads.
#[test]
fn a_strict_check_adds_no_file_that_fastgates_own_variable_names() {
    let project = project("", r#","xunit.v3.core/2.0.0":{}"#);
    let strict = "checks: { reuse: true, variables: { mode: strict } }\n";
    project.sample.write(".fastgate/fastgate.yaml", strict);
    project.reports("A", A, &[("Adds", "Passed")]);
    project.ends(0, "Test run summary: Passed!\n  total: 1\n");
    let args = ["run", "net.unit", "--no-fail-fast"];
    let (doc, out) = project
        .sample
        .json_env(&args, &[LIGHT_JOBS, (AFTER_SDK, "/their.targets")]);
    assert_eq!(code(&out), 0, "{doc:#}");
    let files = project.saw(AFTER_SDK).expect("a file");
    assert!(files.ends_with("reports.targets"), "{files}");
}

#[test]
fn a_report_with_fewer_tests_than_the_summary_is_a_fault() {
    let project = project("", r#","xunit.v3.core/2.0.0":{}"#);
    project.reports("one", A, &[("Adds", "Passed")]);
    project.ends(0, "Test run summary: Passed!\n  total: 2\n");
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 3, "{doc:#}");
    says(&doc, "2 tests ran, and the reports hold 1");
}

#[test]
fn a_project_without_reports_is_one_case_by_its_exit() {
    let project = project("", "");
    project.ends(0, "Test run summary: Passed!\n  total: 3\n");
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 0, "{doc:#}");
    says(&doc, "Microsoft.Testing.Extensions.TrxReport");
    assert!(!project.calls()[2].contains("trx"));

    let project = self::project("", "");
    let (doc, exit) = project.run(&["--filter", "Adds"]);
    assert_ne!(exit, 0, "{doc:#}");
    says(&doc, "matches none of its");
    let tests = |call: &String| call.starts_with("test ");
    assert!(!project.calls().iter().any(tests), "{:?}", project.calls());

    let project = self::project("", "");
    project.ends(2, "it broke here\n");
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 1, "{doc:#}");
    assert!(
        doc["failures"].to_string().contains("it broke here"),
        "{doc:#}"
    );

    let project = self::project("", "");
    project.ends(0, "Test run summary: Zero tests ran\n  total: 0\n");
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 3, "{doc:#}");
    says(&doc, "no test ran");
}

#[test]
fn a_restore_that_failed_names_its_error() {
    let project = project("", "");
    let root = project.sample.dir.path().canonicalize().unwrap();
    let error = format!("{}/A/A.csproj : error NU1101: no package X", root.display());
    project.tool("restore", &format!("{error}\n"));
    project.tool("restore-exit", "1");
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 1, "{doc:#}");
    says(&doc, "error NU1101: no package X");
    assert_eq!(project.calls().len(), 2);
}

#[test]
fn a_restore_that_failed_without_a_named_error_shows_its_last_lines() {
    let project = project("", "");
    project.tool(
        "restore",
        "Determining projects to restore...\nUnable to load the service index for source https://example.invalid/v3/index.json\n",
    );
    project.tool("restore-exit", "1");
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 3, "{doc:#}");
    says(&doc, "`dotnet restore` failed and named no error");
    says(&doc, "Unable to load the service index");
    assert_eq!(project.calls().len(), 2);
}
