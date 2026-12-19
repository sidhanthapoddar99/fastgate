use super::*;

const CASES: &str = r#"<testcase name="adds" classname="" time="0.1" file="b.test.ts"/>"#;

fn junit(cases: &str, tests: usize) -> String {
    let file = format!(r#"name="b.test.ts" file="b.test.ts" tests="{tests}""#);
    format!("<testsuites tests=\"{tests}\"><testsuite {file}>{cases}</testsuite></testsuites>")
}

#[test]
fn bun_spreads_its_files_and_each_case_keeps_its_folder() {
    for (key, flag) in [("", None), ("\nisolate = false", Some("--no-isolate"))] {
        let target = format!("runner = 'bun'\nthreads = 2\ncwd = 'web/ui'{key}");
        let project = Project::new(&target);
        project.sample.write("web/ui/b.test.ts", "");
        write(project.bin.path(), "report", &junit(CASES, 1));
        project.ends(0, "b.test.ts:\n(pass) adds\n");
        let (doc, exit) = project.run(&["--case", "web/ui/b.test.ts adds"]);
        assert_eq!(exit, 0, "{doc:#}");
        assert_eq!(doc["cases"]["passed"], 1, "{doc:#}");
        assert_eq!(doc["targets"][0]["tool"], "bun 1.4.5", "{doc:#}");
        let args: Vec<_> = project.told("args").lines().map(str::to_owned).collect();
        assert_eq!(args[0], "test");
        assert!(args.contains(&"--parallel=2".to_owned()), "{args:?}");
        assert_eq!(
            args.iter()
                .find(|arg| *arg == "--no-isolate")
                .map(String::as_str),
            flag
        );
        let env = project.told("env");
        for line in ["CI=true", "AGENT=0"] {
            assert!(env.lines().any(|own| own == line), "{line}: {env}");
        }
        assert!(!doc.to_string().contains("FG6002"), "{doc:#}");
    }
}

#[test]
fn a_bun_report_that_is_missing_or_incomplete_is_no_pass() {
    let project = Project::new("runner = 'bun'");
    for (report, why) in [
        ("", "without its JUnit file"),
        (&junit(CASES, 2), "says 2 cases"),
    ] {
        write(project.bin.path(), "report", report);
        let (doc, exit) = project.run(&[]);
        assert_eq!(exit, 3, "{doc:#}");
        says(&doc, "FG6021", why);
    }
}

#[test]
fn a_second_try_and_an_error_between_the_cases_come_from_what_bun_prints() {
    let project = Project::new("runner = 'bun'");
    write(project.bin.path(), "report", &junit(CASES, 1));
    project.ends(0, "b.test.ts:\n(pass) adds (attempt 2) [1.00ms]\n");
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 1, "{doc:#}");
    assert_eq!(doc["failures"][0]["retries"], 1, "{doc:#}");

    let error = "# Unhandled error between tests\n---\nerror: Cannot find module './x'\n---\n";
    for report in [junit(CASES, 1), String::new()] {
        write(project.bin.path(), "report", &report);
        project.ends(1, &format!("b.test.ts:\n(pass) adds\n{error}"));
        let (doc, exit) = project.run(&[]);
        assert_eq!(exit, 1, "{doc:#}");
        says(&doc, "FG6012", "Cannot find module './x'");
    }
}

#[test]
fn an_old_bun_runs_its_files_one_by_one_and_the_run_says_so() {
    let project = Project::new("runner = 'bun'");
    write(project.bin.path(), "header", "bun test v1.2.0 (abc)\n");
    write(project.bin.path(), "report", &junit(CASES, 1));
    project.ends(0, "b.test.ts:\n(pass) adds\n");
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 0, "{doc:#}");
    says(&doc, "FG6002", "one after another");
}

#[test]
fn a_project_launcher_receives_the_native_reporter_arguments_once() {
    let project =
        Project::new("runner = 'bun'\nlauncher = ['bun', 'partition.ts', 'first', '{args}']");
    write(project.bin.path(), "report", &junit(CASES, 1));
    project.ends(0, "b.test.ts:\n(pass) adds\n");
    crate::common::commit(project.sample.dir.path(), "web");
    let (doc, exit) = project.run(&["--cache"]);
    assert_eq!(exit, 0, "{doc:#}");
    let why = doc["targets"][0]["cache"]["why"].as_str().unwrap();
    assert!(why.contains("project driver"), "{why}");
    assert_eq!(doc["targets"][0]["cache"]["code"], "FG6043", "{doc}");
    assert!(why.contains("paths") && why.contains("FG6043"), "{why}");
    let output = project
        .sample
        .kept_command()
        .args(["run", "web", "--cache", "--agent"])
        .env(LIGHT_JOBS.0, LIGHT_JOBS.1)
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        output.status.success() && text.contains("FG6043") && text.contains("paths"),
        "{text}"
    );
    let args = project.told("args");
    let args: Vec<_> = args.lines().collect();
    assert_eq!(&args[..3], &["partition.ts", "first", "--reporter=junit"]);
    assert!(!args.contains(&"test"));
    assert!(!args.contains(&"{args}"));
    assert!(
        !args.iter().any(|arg| arg.starts_with("--parallel")),
        "the driver chooses its own configuration"
    );
    assert_eq!(doc["cases"]["passed"], 1);
}
