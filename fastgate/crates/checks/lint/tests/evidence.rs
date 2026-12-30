//! A unit passes only on positive evidence: the tool ran, exited with a code its documentation
//! calls clean, its whole report was read, it checked the files it was given, and no file changed.
//! Anything else is not run, never passed. Each state goes through `run`, not only the parsers.

use crate::common;
use crate::common::{Project, codes};
use fastgate_diag::findings::Status;
use fastgate_workspace::check::Tool;

fn ruff_project() -> Project {
    Project::new(
        Tool::Ruff,
        &[
            ("app/pyproject.toml", "[tool.ruff]\n"),
            ("app/pkg/a.py", "x = 1\n"),
            ("app/pkg/b.py", "y = 2\n"),
        ],
    )
}

#[test]
fn each_state_of_a_tools_run_has_one_verdict() {
    for (state, code) in [
        ("crash", "FG9004"),
        ("signal", "FG9004"),
        ("garbage", "FG9004"),
        ("exit7", "FG9004"),
        ("edit", "FG9013"),
    ] {
        let mut p = ruff_project();
        p.put("app/pkg/c.py", "bad = 3\n");
        p.set("state", state);
        let r = p.run(&p.unit(Tool::Ruff, &["pkg"], &[]));
        assert_eq!(
            r.status(),
            Status::NotRun,
            "state `{state}`: {:?}",
            r.problems()
        );
        assert!(
            codes(&r).contains(&code),
            "state `{state}`: {:?}",
            codes(&r)
        );
    }
}

#[test]
fn a_check_tells_the_tool_last_that_it_may_not_fix() {
    let p = ruff_project();
    p.run(&p.unit(Tool::Ruff, &["pkg"], &["--line-length", "90"]));
    let check = p
        .calls()
        .lines()
        .find(|l| l.contains("--output-format"))
        .map(str::to_owned);
    let check = check.expect("a check call");
    let at = |w: &str| {
        check
            .find(w)
            .unwrap_or_else(|| panic!("`{w}` in `{check}`"))
    };
    assert!(at("--no-fix") > at("--line-length"), "{check}");
}

#[test]
fn a_projects_argument_that_controls_fixing_or_the_report_is_refused() {
    for args in [
        &["--fix"][..],
        &["--output-format", "text"],
        &["--exit-zero"],
    ] {
        let p = ruff_project();
        let r = p.run(&p.unit(Tool::Ruff, &["pkg"], args));
        assert_eq!(r.status(), Status::NotRun, "{args:?}");
        assert_eq!(codes(&r), ["FG9008"], "{args:?}");
        assert_eq!(p.calls(), "", "{args:?}: the tool never ran");
    }
}

#[test]
fn a_version_banner_before_the_tools_own_is_refused() {
    let p = ruff_project();
    p.set("version.txt", "0.17.6 wrapper\nruff 0.11.0\n");
    let r = p.run(&p.unit(Tool::Ruff, &["pkg"], &[]));
    assert_eq!(r.status(), Status::NotRun);
    assert_eq!(codes(&r), ["FG9003"]);
}

#[test]
fn a_version_change_is_refused_on_a_repeat_run() {
    let p = ruff_project();
    let unit = p.unit(Tool::Ruff, &["pkg"], &[]);
    assert_eq!(p.run(&unit).status(), Status::Passed);
    p.set("version.txt", "ruff 0.18.0\n");
    let r = p.run(&unit);
    assert_eq!(r.status(), Status::NotRun);
    assert_eq!(codes(&r), ["FG9003"]);
}

#[test]
fn a_mypy_syntax_error_fails_with_its_finding() {
    let p = Project::new(Tool::Mypy, &[("app/pkg/a.py", "def f(:\n")]);
    p.set("state", "syntax");
    let r = p.run(&p.unit(Tool::Mypy, &["pkg"], &[]));
    assert_eq!(r.status(), Status::Failed, "{:?}", r.problems());
    assert_eq!(r.findings()[0].rule.as_deref(), Some("syntax"));
}

#[test]
fn a_whole_unit_the_formatter_ignores_has_not_run() {
    let p = Project::new(Tool::Oxfmt, &[("app/src/a.ts", "const a = 1;\n")]);
    p.set("state", "ignored");
    let r = p.run(&p.unit(Tool::Oxfmt, &["src"], &[]));
    assert_eq!(r.status(), Status::NotRun, "{:?}", r.findings());
    assert_eq!(codes(&r), ["FG9007"]);
}

#[test]
fn a_warning_limit_holds_over_the_whole_unit() {
    let p = Project::new(
        Tool::Oxlint,
        &[("app/src/a.ts", "warn\n"), ("app/src/b.ts", "warn\n")],
    );
    let unit = p.unit(Tool::Oxlint, &["src"], &["--max-warnings=1"]);
    let r = p.run(&unit);
    assert_eq!(r.status(), Status::Failed, "{:?}", r.problems());
    assert_eq!(p.run(&unit).status(), Status::Failed, "and on a repeat run");
}

#[test]
fn a_mypy_version_suffix_must_be_its_compiled_status() {
    let p = Project::new(Tool::Mypy, &[("app/pkg/a.py", "x = 1\n")]);
    p.set(
        "fake.sh",
        "printf 'mypy 2.4.1 (wrapper, actual 2.5.0)\\n'\n",
    );
    let r = p.run(&p.unit(Tool::Mypy, &["pkg"], &[]));
    assert_eq!(r.status(), Status::NotRun);
    assert_eq!(codes(&r), ["FG9003"]);
}

#[test]
fn a_helper_with_closed_pipes_keeps_the_unit_under_supervision() {
    let p = ruff_project();
    p.set(
        "fake.sh",
        r#"
if [ "$1" = --version ]; then echo 'ruff 0.17.6'; exit 0; fi
case "$*" in
  *--show-files*) echo pkg/a.py ;;
  *)
    sleep 30 </dev/null >/dev/null 2>&1 &
    echo "$!" >helper.pid
    echo '[2026-11-29][00:00:00][ruff::diagnostics][DEBUG] Checking: pkg/a.py' >&2
    echo '[2026-11-29][00:00:00][ruff::commands::check][DEBUG] Checked 1 files in: 1ms' >&2
    echo '[]'
    ;;
esac
"#,
    );
    // The helper outlives the supervisor's retirement grace. Give version, discovery and
    // check startup the usual budget so this measures the leftover tree, not startup speed.
    let r = p.run(&p.unit(Tool::Ruff, &["pkg"], &[]));
    assert_eq!(r.status(), Status::NotRun);
    assert_eq!(codes(&r), ["FG9004"], "{:?}", r.problems());
    let pid = std::fs::read_to_string(p.root().join("app/helper.pid")).expect("helper started");
    let stat = std::fs::read_to_string(format!("/proc/{}/stat", pid.trim()));
    if let Ok(stat) = stat {
        assert!(
            stat.rsplit_once(')')
                .is_some_and(|(_, fields)| fields.starts_with(" Z "))
        );
    }
}

/// Bound to the first cores, the checks of runs at the same time would share those while others idle.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "its fake reads the cores from /proc, which only Linux has"
)]
fn a_tool_is_told_its_threads_and_may_run_on_every_core() {
    let p = ruff_project();
    p.set(
        "fake.sh",
        r#"
grep Cpus_allowed_list: "/proc/$$/status" >> cores.log
if [ "$1" = --version ]; then echo 'ruff 0.17.6'; exit 0; fi
echo "$RAYON_NUM_THREADS" >> threads.log
case "$*" in
  *--show-files*) echo pkg/a.py ;;
  *)
    echo '[2026-11-29][00:00:00][ruff::diagnostics][DEBUG] Checking: pkg/a.py' >&2
    echo '[2026-11-29][00:00:00][ruff::commands::check][DEBUG] Checked 1 files in: 1ms' >&2
    echo '[]' ;;
esac
"#,
    );
    let r = p.run_with(&p.unit(Tool::Ruff, &["pkg"], &[]), 1);
    assert_eq!(r.status(), Status::Passed, "{:?}", r.problems());
    let read = |log: &str| std::fs::read_to_string(p.root().join("app").join(log)).expect("log");
    assert_eq!(read("threads.log"), "1\n1\n", "the listing and the check");
    let own = std::fs::read_to_string("/proc/thread-self/status").expect("own cores");
    let own = own
        .lines()
        .find(|line| line.starts_with("Cpus_allowed_list:"));
    let cores = read("cores.log");
    assert_eq!(cores.lines().count(), 3, "{cores}");
    assert!(cores.lines().all(|line| Some(line) == own), "{cores}");
}

#[test]
fn report_writing_arguments_are_refused_before_any_tool_phase() {
    let p = Project::new(Tool::Mypy, &[("app/pkg/a.py", "x = 1\n")]);
    for args in [
        &["--junit-xml", "pkg/a.py"][..],
        &["--html-report=pkg"],
        &["--output=pkg/a.py"],
        &["--junit-xm=pkg/a.py"],
    ] {
        let mut unit = p.unit(Tool::Mypy, &["pkg"], &[]);
        unit.launcher.extend(args.iter().map(|arg| (*arg).into()));
        let r = p.run(&unit);
        assert_eq!(r.status(), Status::NotRun, "{args:?}");
        assert_eq!(codes(&r), ["FG9008"], "{args:?}");
        assert!(r.problems()[0].cause.contains("controls edits"), "{args:?}");
        assert_eq!(p.calls(), "");
    }
}

#[test]
fn restoring_bytes_or_replacing_with_identical_bytes_cannot_certify_a_check() {
    for state in ["restored", "replaced"] {
        let p = ruff_project();
        p.set(
            "fake.sh",
            r#"
if [ "$1" = --version ]; then echo 'ruff 0.17.6'; exit 0; fi
case "$*" in
  *--show-files*) echo pkg/a.py ;;
  *)
    cp -p pkg/a.py saved.py
    case "$(cat state)" in
      restored)
        printf 'temporary clean input\n' > pkg/a.py
        cat saved.py > pkg/a.py
        touch -r saved.py pkg/a.py
        ;;
      replaced)
        mv saved.py pkg/a.py
        ;;
    esac
    echo '[2026-11-29][00:00:00][ruff::diagnostics][DEBUG] Checking: pkg/a.py' >&2; echo '[2026-11-29][00:00:00][ruff::commands::check][DEBUG] Checked 1 files in: 1ms' >&2; echo '[]'
    ;;
esac
"#,
        );
        p.set("state", state);
        let r = p.run(&p.unit(Tool::Ruff, &["pkg"], &[]));
        assert_eq!(r.status(), Status::NotRun, "{state}: {:?}", r.problems());
        assert_eq!(codes(&r), ["FG9013"], "{state}");
        assert_eq!(
            std::fs::read_to_string(p.root().join("app/pkg/a.py")).expect("file"),
            "x = 1\n"
        );
    }
}

#[test]
fn runner_failures_stop_the_whole_unit() {
    type Failure = (
        &'static str,
        &'static str,
        fn() -> fastgate_diag::findings::UnitResult,
    );
    let rows: [Failure; 3] = [
        ("missing launcher", "FG9002", || launch_result(false)),
        ("timeout", "FG9005", || launch_result(true)),
        ("late formatter chunk", "FG9004", late_formatter_result),
    ];
    let actual: Vec<_> = rows
        .into_iter()
        .map(|(case, code, run)| {
            let result = run();
            (
                case,
                code,
                result.status(),
                codes(&result)
                    .iter()
                    .map(|c| (*c).to_owned())
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    for (case, expected, status, codes) in actual {
        assert_eq!(
            (status, codes),
            (Status::NotRun, vec![expected.to_owned()]),
            "{case}"
        );
    }
}

fn launch_result(launchable: bool) -> fastgate_diag::findings::UnitResult {
    let p = ruff_project();
    p.set(
        "fake.sh",
        r#"
if [ "$1" = --version ]; then echo 'ruff 0.17.6'; exit 0; fi
case "$*" in
  *--show-files*) echo pkg/a.py ;;
  *) exec sleep 30 ;;
esac
"#,
    );
    let mut unit = p.unit(Tool::Ruff, &["pkg"], &[]);
    if launchable {
        p.run_limit(&unit, std::time::Duration::from_millis(500))
    } else {
        unit.launcher = vec!["./absent-launcher".into()];
        p.run(&unit)
    }
}

fn late_formatter_result() -> fastgate_diag::findings::UnitResult {
    let mut p = Project::new(Tool::Oxfmt, &[]);
    for i in 0..500 {
        p.put(
            &format!("app/src/a{i:03}{}.ts", "z".repeat(210)),
            "let x = 1;\n",
        );
    }
    p.put("app/src/z-trigger.ts", "let x = 1;\n");
    p.set("fake.sh", r#"
if [ "$1" = --version ]; then echo 'Version: 0.80.0'; exit 0; fi
case "$*" in
  *z-trigger.ts*) echo "missing report suffix"; exit 0 ;;
esac
n=0
for arg in "$@"; do case "$arg" in *.ts) n=$((n+1));; esac; done
printf 'answered %s\n' "$n" >> calls.log
printf 'Checking formatting...\n\nAll matched files use the correct format.\nFinished in 1ms on %s files using 1 threads.\n' "$n"
"#);
    let result = p.run(&p.unit(Tool::Oxfmt, &["src"], &[]));
    assert!(p.calls().contains("answered "), "an early chunk ran");
    result
}

#[test]
fn a_finding_from_outside_a_formatter_chunk_is_not_evidence() {
    let p = Project::new(Tool::Oxfmt, &[("app/src/a.ts", "let x = 1;\n")]);
    p.set("fake.sh", r#"
if [ "$1" = --version ]; then echo 'Version: 0.80.0'; exit 0; fi
printf 'Checking formatting...\n\nother/a.ts (0ms)\nFormat issues found in above 1 files. Run without `--check` to fix.\nFinished in 0ms on 1 files using 1 threads.\n'
exit 1
"#);
    let result = p.run(&p.unit(Tool::Oxfmt, &["src"], &[]));
    assert_eq!(result.status(), Status::NotRun);
    assert_eq!(codes(&result), ["FG9004"]);
    assert!(result.problems()[0].cause.contains("app/other/a.ts"));
}

#[test]
fn a_project_finding_outside_the_batch_fails_without_claiming_coverage() {
    let p = Project::new(Tool::Oxfmt, &[("app/src/a.ts", "let x = 1;\n")]);
    // The formatter walked the folder, including a file outside the input list.
    p.set("other.yaml", "paths: []\n");
    p.set("fake.sh", r#"
if [ "$1" = --version ]; then echo 'Version: 0.80.0'; exit 0; fi
printf 'Checking formatting...\n\nother.yaml (0ms)\nFormat issues found in above 1 files. Run without `--check` to fix.\nFinished in 0ms on 2 files using 1 threads.\n'
exit 1
"#);
    let unit = p.unit(Tool::Oxfmt, &["src"], &[]);
    let result = p.run(&unit);
    assert_eq!(result.status(), Status::Failed, "{:?}", result.problems());
    assert_eq!(result.findings()[0].file.as_deref(), Some("app/other.yaml"));
    assert!(result.covered_paths().is_empty());

    let link = p.root().join("app/other.yaml");
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("src/a.ts", link).unwrap();
    assert_eq!(codes(&p.run(&unit)), ["FG9004"]);
}

#[test]
fn a_ruff_finding_outside_the_batch_must_name_a_project_file() {
    let p = ruff_project();
    p.set(
        "fake.sh",
        r#"
if [ "$1" = --version ]; then echo 'ruff 0.17.6'; exit 0; fi
case "$*" in *--show-files*) echo pkg/a.py; exit 0 ;; esac
echo '[2026-11-29][00:00:00][ruff::diagnostics][DEBUG] Checking: pkg/a.py' >&2
echo '[2026-11-29][00:00:00][ruff::commands::check][DEBUG] Checked 1 files in: 1ms' >&2
cat report
if grep -q warning report; then exit 0; fi
exit 1
"#,
    );
    let unit = p.unit(Tool::Ruff, &["pkg"], &[]);
    let item = r#"{"filename":"pkg/b.py","message":"bad"}"#;
    p.set("report", &format!("[{item}]"));
    let result = p.run(&unit);
    assert_eq!(result.status(), Status::Failed, "{:?}", result.problems());
    assert_eq!(result.findings()[0].file.as_deref(), Some("app/pkg/b.py"));

    p.set(
        "report",
        r#"[{"filename":"pkg/b.py","message":"bad","severity":"warning"}]"#,
    );
    let warning = p.run(&unit);
    assert_eq!(warning.status(), Status::Failed, "{:?}", warning.problems());
    assert_eq!(warning.errors(), 0, "keep the tool's severity");
    assert!(warning.covered_paths().is_empty());

    let other = r#"{"filename":"../../gone.py","message":"bad"}"#;
    p.set("report", &format!("[{item},{other}]"));
    let result = p.run(&unit);
    assert_eq!(codes(&result), ["FG9004"]);
    assert!(result.problems()[0].cause.contains("gone.py"));
}

#[test]
fn an_unreadable_type_check_shows_only_the_escaped_line_that_failed() {
    let p = Project::new(Tool::Tsc, &[("app/a.ts", "")]);
    p.set(
        "fake.sh",
        r#"
if [ "$1" = --version ]; then echo 'Version 7.0.2'; exit 0; fi
printf 'tsc\tHELP\033 https://user:private@host/%.300d\nnext line\n' 0
exit 1
"#,
    );
    let result = p.run(&p.unit(Tool::Tsc, &[], &[]));
    assert_eq!(codes(&result), ["FG9004"]);
    let cause = &result.problems()[0].cause;
    assert!(cause.contains(r"tsc\tHELP\u{1b}"), "{cause}");
    assert!(!cause.contains("private") && !cause.contains("next line"));
    assert!(!cause.contains(char::is_control));
    assert!(cause.chars().count() <= 200);
}

#[test]
fn a_mypy_report_in_the_project_config_is_refused() {
    let p = Project::new(
        Tool::Mypy,
        &[
            ("app/pkg/a.py", "x = 1\n"),
            ("app/pyproject.toml", "[tool.mypy]\nhtml_report = 'pkg'\n"),
        ],
    );
    let r = p.run(&p.unit(Tool::Mypy, &["pkg"], &[]));
    assert_eq!(r.status(), Status::NotRun);
    assert_eq!(codes(&r), ["FG9008"]);
    assert!(p.calls().is_empty());
}

#[test]
fn a_formatter_split_cannot_erase_the_parents_finding() {
    let p = Project::new(
        Tool::Oxfmt,
        &[
            ("app/src/a.ts", "const a = 1;\n"),
            ("app/src/b.py", "pass\n"),
        ],
    );
    p.set("fake.sh", r#"
if [ "$1" = --version ]; then echo 'Version: 0.80.0'; exit 0; fi
printf 'Checking formatting...\n\n'
case "$*" in
  *a.ts*b.py*)
    printf 'src/a.ts (0ms)\nFormat issues found in above 1 files. Run without `--check` to fix.\nFinished in 1ms on 1 files using 1 threads.\n'
    exit 1 ;;
  *a.ts*) printf 'All matched files use the correct format.\nFinished in 1ms on 1 files using 1 threads.\n' ;;
  *) echo 'Expected at least one target file. All matched files may have been excluded by ignore rules.' >&2; exit 2 ;;
esac
"#);
    let result = p.run(&p.unit(Tool::Oxfmt, &["src"], &[]));
    assert_eq!(result.status(), Status::NotRun);
    assert_eq!(codes(&result), ["FG9004"]);
}

#[test]
fn an_entry_the_formatter_skips_whole_is_not_run() {
    let p = Project::new(
        Tool::Oxfmt,
        &[("app/src/a.ts", "ugly\n"), ("app/image/a.png", "image\n")],
    );
    let unit = p.unit(Tool::Oxfmt, &["src", "image"], &[]);
    let result = p.run(&unit);
    assert_eq!(result.status(), Status::NotRun);
    assert_eq!(codes(&result), ["FG9007"]);
}

#[test]
fn replacing_a_directory_and_its_inputs_is_detected_by_the_file_stat() {
    let p = ruff_project();
    p.set(
        "fake.sh",
        r#"
if [ "$1" = --version ]; then echo 'ruff 0.17.6'; exit 0; fi
case "$*" in
  *--show-files*) echo pkg/a.py ;;
  *) mv pkg old; mkdir pkg; cp -p old/a.py pkg/a.py; echo '[2026-11-29][00:00:00][ruff::diagnostics][DEBUG] Checking: pkg/a.py' >&2; echo '[2026-11-29][00:00:00][ruff::commands::check][DEBUG] Checked 1 files in: 1ms' >&2; echo '[]' ;;
esac
"#,
    );
    let result = p.run(&p.unit(Tool::Ruff, &["pkg"], &[]));
    assert_eq!(result.status(), Status::NotRun);
    assert_eq!(codes(&result), ["FG9013"]);
}

#[test]
fn an_in_place_edit_to_a_tracked_import_outside_the_operands_is_not_run() {
    let p = Project::new(
        Tool::Mypy,
        &[
            ("app/pkg/a.py", "import helper"),
            ("app/helper.py", "x = 1"),
        ],
    );
    let native = common::fake(Tool::Mypy);
    p.set("fake.sh", &native.replace(
        "echo \"LOG:  Build finished in 0.001 seconds with 1 modules, and 0 errors\"",
        "printf 'y' | dd of=helper.py bs=1 count=1 conv=notrunc status=none\necho \"LOG:  Build finished in 0.001 seconds with 1 modules, and 0 errors\"",
    ));
    let result = p.run(&p.unit(Tool::Mypy, &["pkg"], &[]));
    assert_eq!(
        std::fs::read_to_string(p.root().join("app/helper.py")).expect("import"),
        "y = 1"
    );
    assert_eq!(result.status(), Status::NotRun, "{:?}", result.problems());
    assert_eq!(codes(&result), ["FG9013"]);
}

#[test]
fn a_version_probe_cannot_change_a_native_only_selected_input() {
    let p = ruff_project();
    p.set("ignored.py", "bad = 1\n");
    let fake = common::fake(Tool::Ruff).replace(
        "then cat version.txt",
        "then printf 'x = 1\\n' > ignored.py; cat version.txt",
    );
    p.set("fake.sh", &fake);
    let result = p.run(&p.unit(Tool::Ruff, &["ignored.py"], &[]));
    assert_eq!(
        std::fs::read_to_string(p.root().join("app/ignored.py")).expect("file"),
        "x = 1\n"
    );
    assert_eq!(result.status(), Status::NotRun, "{:?}", result.problems());
    assert_eq!(codes(&result), ["FG9013"]);
}
