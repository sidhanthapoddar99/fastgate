use super::*;

const CASES: &str = r#"<testcase name="adds" classname="" time="0.1" file="b.test.ts"/>"#;

fn junit(cases: &str, tests: usize) -> String {
    let file = format!(r#"name="b.test.ts" file="b.test.ts" tests="{tests}""#);
    format!("<testsuites tests=\"{tests}\"><testsuite {file}>{cases}</testsuite></testsuites>")
}

#[test]
fn bun_spreads_its_files_and_each_case_keeps_its_folder() {
    for (key, flag) in [("", None), ("\nisolate = false", Some("--no-isolate"))] {
        let target = format!("runner = 'bun'\ncwd = 'web/ui'{key}\n[machine]\ncpu = '2'");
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

#[test]
fn an_unkeyed_audit_watches_a_project_driver_without_enabling_reuse() {
    let project = Project::new("runner = 'bun'\nlauncher = ['sh', 'drive.sh', '{args}']");
    project
        .sample
        .write("drive.sh", "cat choice.txt >/dev/null\nexec bun \"$@\"\n");
    project.sample.write("choice.txt", "suite");
    write(project.bin.path(), "report", &junit(CASES, 1));
    project.ends(0, "b.test.ts:\n(pass) adds\n");
    crate::common::commit(project.sample.dir.path(), "a project driver");
    let (doc, out) = project.sample.json(&["check", "--reads", "web"]);
    assert_eq!(code(&out), 0, "{doc}");
    let reads = &doc["reads"];
    assert_eq!(reads["run"]["status"], "passed", "{doc}");
    assert!(reads["folders"]["watched"].as_u64().unwrap() > 0, "{doc}");
    assert_eq!(reads["complete"], false, "{doc}");
    assert!(
        reads["unclassified"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "choice.txt"),
        "{doc}"
    );
    assert!(reads["lines"].as_array().unwrap().is_empty(), "{doc}");
    let (normal, exit) = project.run(&["--cache"]);
    assert_eq!(exit, 0, "{normal}");
    assert_eq!(normal["targets"][0]["cache"]["code"], "FG6043", "{normal}");
    assert!(normal["targets"][0]["reused"].is_null(), "{normal}");
}

/// Report each operand and fail exactly when a selected file contains "fail".
const SELECTED: &str = r#"#!/bin/sh
test "$*" != --version || { echo 1.4.5; exit; }
printf '%s\n' "$@" > "$(dirname "$0")/args"
echo 'bun test v1.4.5 (abc) 2x PARALLEL'
count=0 failed=0 cases=''
for word; do
  case $word in
    --reporter-outfile=*) report=${word#*=} ;;
    ./*.test.ts)
      name=${word#./}
      count=$((count+1))
      result=pass error=''
      if grep -q fail "$word"; then failed=1; result=fail; error='<failure message="red"/>'; fi
      printf '%s:\n(%s) check\n' "$name" "$result" >&2
      cases="$cases<testsuite name=\"$name\" file=\"$name\" tests=\"1\"><testcase name=\"check\" time=\"0.01\" file=\"$name\">$error</testcase></testsuite>" ;;
  esac
done
printf '<testsuites tests="%s">%s</testsuites>' "$count" "$cases" > "$report"
exit "$failed"
"#;

#[test]
fn bun_uses_the_same_sorted_selection_for_execution_and_reuse() {
    let project = Project::narrow(
        "runner = 'bun'\ntest-files = { patterns = ['**/*.test.ts', '!slow/**', 'slow/also.test.ts'] }",
    );

    write_script(&project.bin.path().join("bun"), SELECTED);
    project.sample.write("slow/also.test.ts", "");
    project.sample.write("slow/ignored.test.ts", "");
    project.sample.write("b.test.ts", "");
    crate::common::commit(project.sample.dir.path(), "tests");
    let run = |state: &str, expected: i32| {
        let (doc, exit) = project.run(&["--cache"]);
        assert_eq!(exit, expected, "{doc}");
        assert_eq!(doc["targets"][0]["cache"]["state"], state, "{doc}");
        project
            .told("args")
            .lines()
            .filter(|a| a.ends_with(".test.ts"))
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        run("fresh", 0),
        ["./a.test.ts", "./b.test.ts", "./slow/also.test.ts"]
    );
    run("reused", 0);
    project.sample.write("slow/ignored.test.ts", "fail");
    run("reused", 0);
    project.sample.write("new.test.ts", "fail");
    assert_eq!(
        run("fresh", 1),
        [
            "./a.test.ts",
            "./b.test.ts",
            "./new.test.ts",
            "./slow/also.test.ts"
        ]
    );
    project.sample.write("new.test.ts", "ok");
    run("fresh", 0);
    run("reused", 0);
    project.sample.write("new.test.ts", "fail again");
    run("fresh", 1);
}

#[test]
fn bunfig_is_an_input_even_outside_the_boundary() {
    let project = Project::narrow(
        "runner='bun'\ncwd='web'\ntest-files={patterns=['*.test.ts']}\nbunfig='custom.toml'",
    );

    project.sample.write("web/b.test.ts", "");
    project.sample.write("web/custom.toml", "[test]");
    project.ends(0, "b.test.ts:\n(pass) adds\n");
    write(project.bin.path(), "report", &junit(CASES, 1));
    crate::common::commit(project.sample.dir.path(), "tests");
    let run = |state: &str| {
        let (doc, exit) = project.run(&["--cache"]);
        assert_eq!(exit, 0, "{doc}");
        assert_eq!(doc["targets"][0]["cache"]["state"], state, "{doc}");
    };
    run("fresh");
    let args = project.told("args");
    assert!(
        args.contains("--config=./custom.toml") && !args.contains("--parallel"),
        "{args}"
    );
    run("reused");
    project
        .sample
        .write("web/custom.toml", "[test]\ntimeout=100");
    run("fresh");
}

#[test]
fn empty_file_globs_never_start_an_unfiltered_bun_test() {
    let project = Project::new("runner = 'bun'\ntest-files = { patterns = ['missing/**'] }");
    let (doc, exit) = project.run(&["--no-cache"]);
    assert_eq!(exit, 3, "{doc}");
    assert!(doc.to_string().contains("matched no test files"), "{doc}");
    assert!(!project.bin.path().join("args").exists());
}

#[test]
fn a_prepared_folder_must_hold_the_selected_test_bytes() {
    let project = Project::new(
        "runner = 'bun'\ncwd = 'prepared'\ntest-files = { root = 'source', patterns = ['*.test.ts'] }\nargs = ['--config=./bunfig.custom.toml']",
    );
    project.sample.write("source/b.test.ts", "new");
    project.sample.write("prepared/b.test.ts", "stale");
    project.ends(0, "b.test.ts:\n(pass) adds\n");
    write(project.bin.path(), "report", &junit(CASES, 1));
    crate::common::commit(project.sample.dir.path(), "test sources");
    let (doc, exit) = project.run(&["--cache"]);
    assert_eq!(exit, 3, "{doc}");
    assert!(doc.to_string().contains("b.test.ts"), "{doc}");
    assert!(!project.bin.path().join("args").exists());
    project.sample.write("prepared/b.test.ts", "new");
    let (doc, exit) = project.run(&["--cache"]);
    assert_eq!(exit, 0, "{doc}");
    let args = project.told("args");
    assert!(args.lines().any(|w| w == "./b.test.ts"), "{args}");
    assert!(!args.contains("--parallel"), "{args}");
    assert!(args.contains("--config=./bunfig.custom.toml"), "{args}");
}

#[test]
fn extra_bun_arguments_always_run_fresh() {
    for arg in [
        "./other.test.ts",
        "--test-file-list=names",
        "--cwd=other",
        "--config=custom.toml",
    ] {
        let project = Project::new(&format!(
            "runner='bun'\ntest-files={{patterns=['b.test.ts']}}\nargs=['{arg}']"
        ));
        project.sample.write("b.test.ts", "");
        project.sample.write("other.test.ts", "");
        project.ends(0, "b.test.ts:\n(pass) adds\n");
        write(project.bin.path(), "report", &junit(CASES, 1));
        crate::common::commit(project.sample.dir.path(), "tests");
        for _ in 0..2 {
            let (doc, exit) = project.run(&["--cache"]);
            assert_eq!(exit, 0, "{doc}");
            let cache = &doc["targets"][0]["cache"];
            assert_eq!(cache["code"], "FG6044", "{cache}");
            assert_ne!(cache["state"], "reused");
            assert!(project.told("args").lines().any(|word| word == arg));
        }
    }
}
