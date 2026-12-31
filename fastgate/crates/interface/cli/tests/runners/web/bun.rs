use super::*;

const CASES: &str = r#"<testcase name="adds" classname="" time="0.1" file="b.test.ts"/>"#;

fn junit(cases: &str, tests: usize) -> String {
    let file = format!(r#"name="b.test.ts" file="b.test.ts" tests="{tests}""#);
    format!("<testsuites tests=\"{tests}\"><testsuite {file}>{cases}</testsuite></testsuites>")
}

#[test]
fn bun_spreads_its_files_and_each_case_keeps_its_folder() {
    for (key, flag) in [("", None), (", isolate: false", Some("--no-isolate"))] {
        let project = Project::new(&format!("tool: bun, root: web/ui{key}"));
        project.sample.machine("cpu=2");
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
fn a_folder_filter_starts_only_its_files_and_a_partial_name_suggests_them() {
    let project = Project::new("tool: bun, root: web");
    let file = "src/player/pack/b.test.ts";
    project.sample.write(&format!("web/{file}"), "");
    project.sample.write("web/src/player/packet/a.test.ts", "");
    let report = junit(CASES, 1).replace("b.test.ts", file);
    write(project.bin.path(), "report", &report);
    project.ends(0, &format!("{file}:\n(pass) adds\n"));
    let (doc, exit) = project.run(&["--filter", "player/pack"]);
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(doc["cases"]["passed"], 1, "{doc:#}");
    let args = project.told("args");
    assert!(
        args.lines().any(|arg| arg.ends_with("web/src/player/pack")),
        "{args}"
    );
    assert!(!args.contains("packet") && !args.contains("testNamePattern"));

    let (doc, exit) = project.run(&["--filter", "playe"]);
    assert_eq!(exit, 2, "{doc:#}");
    says(
        &doc,
        "FG6030",
        "fastgate run app.web --filter ./web/src/player/pack/b.test.ts",
    );
}

#[test]
fn a_bun_report_that_is_missing_or_incomplete_is_no_pass() {
    let project = Project::new("tool: bun");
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
    let project = Project::new("tool: bun");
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
    let project = Project::new("tool: bun");
    write(project.bin.path(), "header", "bun test v1.2.0 (abc)\n");
    write(project.bin.path(), "report", &junit(CASES, 1));
    project.ends(0, "b.test.ts:\n(pass) adds\n");
    let (doc, exit) = project.run(&[]);
    assert_eq!(exit, 0, "{doc:#}");
    says(&doc, "FG6002", "one after another");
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
    *.test.ts)
      count=$((count+1))
      result=pass error=''
      if grep -q fail "$word"; then failed=1; result=fail; error='<failure message="red"/>'; fi
      printf '%s:\n(%s) check\n' "$word" "$result" >&2
      cases="$cases<testsuite name=\"$word\" file=\"$word\" tests=\"1\"><testcase name=\"check\" time=\"0.01\" file=\"$word\">$error</testcase></testsuite>" ;;
  esac
done
printf '<testsuites tests="%s">%s</testsuites>' "$count" "$cases" > "$report"
exit "$failed"
"#;

#[test]
fn bun_uses_the_same_sorted_selection_for_execution_and_reuse() {
    let paths = "'**/*.test.ts', '!slow/**', slow/also.test.ts";
    let project = Project::of(paths, "tool: bun");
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
    let project = Project::of("web/*.test.ts", "tool: bun, root: web, bunfig: custom.toml");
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

/// Without a name Bun runs every test that it finds.
#[test]
fn a_group_without_a_test_file_never_starts_bun() {
    let project = Project::new("tool: bun, files: [missing/**]");
    let (doc, exit) = project.run(&["--no-cache"]);
    assert_eq!(exit, 2, "{doc}");
    assert!(
        doc.to_string().contains("has no test for this group"),
        "{doc}"
    );
    assert!(!project.bin.path().join("args").exists());
}

fn web_worktrees() -> (Project, PathBuf, PathBuf) {
    use crate::common::{commit, git};
    let project = Project::new("tool: bun");
    let sample = &project.sample;
    let guard = sample.home.path().join(".claude/guard");
    std::fs::create_dir_all(&guard).unwrap();
    write_script(&guard.join("rm"), "#!/bin/sh\nexit 1\n");
    write(project.bin.path(), "report", &junit(CASES, 1));
    project.ends(0, "b.test.ts:\n(pass) adds\n");
    sample.write(".gitignore", "/generated/\nnode_modules\n");
    sample.write("b.test.ts", "");
    sample.write("generated/data", "same");
    sample.config(&[(
        "boundaries/app.yaml",
        &boundary(ALL, "  web: { tool: bun, files: [b.test.ts] }\n"),
    )]);
    let root = sample.dir.path();
    std::fs::remove_dir_all(root.join(".fastgate-settings")).unwrap();
    commit(root, "web tests");
    let other = sample.home.path().join("other");
    git(
        root,
        &["worktree", "add", "-q", "--detach", other.to_str().unwrap()],
    );
    write(&other, "generated/data", "same");
    for name in ["vitest", "jest"] {
        let file = format!("node_modules/{name}/package.json");
        write(
            &other,
            &file,
            &std::fs::read_to_string(root.join(&file)).unwrap(),
        );
    }
    (project, guard, other)
}

#[test]
fn agents_share_passes_for_web_tests_in_another_worktree() {
    use crate::common::assert_json_exit;
    let (project, guard, other) = web_worktrees();
    let sample = &project.sample;
    let root = sample.dir.path();
    let run = |tree: &std::path::Path, front: &std::path::Path, state: &str| {
        let search = std::env::join_paths([
            front,
            project.bin.path(),
            "/usr/bin".as_ref(),
            "/bin".as_ref(),
        ])
        .unwrap();
        let out = sample
            .command()
            .current_dir(tree)
            .envs([LIGHT_JOBS])
            .env("PATH", search)
            .args(["run", "app.web", "--json"])
            .output()
            .unwrap();
        let report = assert_json_exit(&out, 0);
        assert_eq!(report["targets"][0]["cache"]["state"], state, "{report}");
    };
    run(root, &guard, "fresh");
    run(&other, project.bin.path(), "reused");
    write(&other, "generated/data", "different");
    run(&other, project.bin.path(), "fresh");
}
