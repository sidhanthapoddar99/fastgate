//! A unit uses its tool's eligible files and names any empty path entry.

use crate::common::{Project, codes};
use fastgate_diag::findings::Status;
use fastgate_lint::{Control, Ctx, ReportLimits};
use fastgate_workspace::check::Tool;

#[test]
fn the_formatter_checks_every_kind_it_formats_not_a_fixed_list() {
    let p = Project::new(
        Tool::Oxfmt,
        &[
            ("app/src/a.ts", "const a = 1;\n"),
            ("app/src/c.json", "ugly\n"),
            ("app/src/d.py", "ugly\n"),
        ],
    );
    let r = p.run(&p.unit(Tool::Oxfmt, &["src"], &[]));
    assert_eq!(r.status(), Status::Failed, "{:?}", r.problems());
    let files: Vec<_> = r
        .findings()
        .iter()
        .filter_map(|f| f.file.as_deref())
        .collect();
    assert_eq!(
        files,
        ["app/src/c.json"],
        "the tool skips kinds it cannot format"
    );
}

#[test]
fn a_path_that_holds_no_file_is_an_error_naming_it() {
    let p = Project::new(Tool::Ruff, &[("app/pkg/a.py", "x = 1\n")]);
    let r = p.run(&p.unit(Tool::Ruff, &["pkg", "gone"], &[]));
    assert_eq!(r.status(), Status::NotRun);
    assert_eq!(codes(&r), ["FG9007"]);
    assert!(
        r.problems()[0].cause.contains("`gone`"),
        "{}",
        r.problems()[0].cause
    );
}

#[test]
fn mypy_gets_its_globs_expanded_and_the_root_when_no_path_is_named() {
    let p = Project::new(
        Tool::Mypy,
        &[("app/pkg/a.py", "x = 1\n"), ("app/pkg/b.py", "y = 1\n")],
    );
    p.run(&p.unit(Tool::Mypy, &["pkg/*.py"], &[]));
    let call = p.calls();
    assert!(
        call.contains("pkg/a.py pkg/b.py") && !call.contains('*'),
        "{call}"
    );
    p.clear_calls();
    p.run(&p.unit(Tool::Mypy, &[], &[]));
    assert!(p.calls().trim_end().ends_with(" ."), "{}", p.calls());
}

#[test]
fn a_path_that_starts_with_a_dash_is_never_read_as_an_option() {
    let p = Project::new(Tool::Mypy, &[("app/-x.py", "x = 1\n")]);
    p.run(&p.unit(Tool::Mypy, &["-x.py"], &[]));
    assert!(p.calls().contains(" ./-x.py"), "{}", p.calls());
}

#[test]
fn each_tool_is_held_to_the_cores_it_was_given() {
    let threads = std::thread::available_parallelism()
        .expect("fixture CPU allowance")
        .get()
        .min(3);
    let p = Project::new(Tool::Ruff, &[("app/pkg/a.py", "x = 1\n")]);
    p.run_with(&p.unit(Tool::Ruff, &["pkg"], &[]), 3);
    assert!(
        p.calls().contains(&format!("rayon: {threads}")),
        "{}",
        p.calls()
    );
    let t = Project::new(Tool::Tsc, &[("app/tsconfig.json", "{}"), ("app/a.ts", "")]);
    t.run_with(&t.unit(Tool::Tsc, &[], &[]), 3);
    assert!(
        t.calls().contains(&format!("--checkers {threads}")),
        "{}",
        t.calls()
    );
}

#[test]
fn a_file_git_lists_but_that_is_gone_is_never_handed_to_the_tool() {
    let mut p = Project::new(
        Tool::Oxfmt,
        &[
            ("app/src/a.ts", "const a = 1;\n"),
            ("app/src/gone.ts", "ugly\n"),
        ],
    );
    std::fs::remove_file(p.root().join("app/src/gone.ts")).expect("delete");
    p.files.sort();
    let r = p.run(&p.unit(Tool::Oxfmt, &["src"], &[]));
    assert!(!p.calls().contains("gone.ts"), "{}", p.calls());
    assert_eq!(r.status(), Status::Passed, "{:?}", r.problems());
}

#[test]
fn ruff_checks_a_native_toml_only_listing() {
    let p = Project::new(Tool::Ruff, &[("app/pyproject.toml", "[tool.ruff]\n")]);
    let r = p.run(&p.unit(Tool::Ruff, &["pyproject.toml"], &[]));
    assert_eq!(r.status(), Status::Passed, "{:?}", r.problems());
    assert_eq!(r.checked(), 1);
    assert!(
        p.calls()
            .lines()
            .filter(|line| !line.contains("--show-files"))
            .any(|line| line.contains("--output-format") && line.ends_with("pyproject.toml"))
    );
}

#[test]
fn a_dot_prefix_on_a_file_or_glob_matches_the_project_file() {
    let p = Project::new(Tool::Mypy, &[("app/pkg/a.py", "pass\n")]);
    for entry in ["./pkg/a.py", "./pkg/*.py"] {
        let r = p.run(&p.unit(Tool::Mypy, &[entry], &[]));
        assert_eq!(r.status(), Status::Passed, "{entry}: {:?}", r.problems());
        assert!(p.calls().trim_end().ends_with(" pkg/a.py"));
    }
}

#[test]
fn an_entry_must_contribute_to_the_native_discovery_list() {
    let p = Project::new(
        Tool::Ruff,
        &[("app/py/a.py", "pass\n"), ("app/text/readme.txt", "test\n")],
    );
    let r = p.run(&p.unit(Tool::Ruff, &["py", "text"], &[]));
    assert_eq!(r.status(), Status::NotRun, "{:?}", r.problems());
    assert_eq!(codes(&r), ["FG9007"]);
    assert!(r.problems()[0].cause.contains("`text`"));
}

#[test]
fn a_git_file_replaced_by_a_directory_is_refused_even_beside_a_valid_entry() {
    let p = Project::new(
        Tool::Ruff,
        &[
            ("app/pkg/valid.py", "pass\n"),
            ("app/replaced.py", "pass\n"),
        ],
    );
    let replaced = p.root().join("app/replaced.py");
    std::fs::remove_file(&replaced).expect("replace original");
    std::fs::create_dir(&replaced).expect("directory");
    let r = p.run(&p.unit(Tool::Ruff, &["pkg", "replaced.py"], &[]));
    assert_eq!(r.status(), Status::NotRun);
    assert!(r.problems()[0].cause.contains("app/replaced.py"));
}

#[test]
fn a_native_list_cannot_claim_a_link_as_an_input() {
    let p = Project::new(Tool::Ruff, &[("app/pkg/valid.py", "pass\n")]);
    std::os::unix::fs::symlink("valid.py", p.root().join("app/pkg/linked.py")).expect("link");
    p.set(
        "fake.sh",
        r#"
if [ "$1" = --version ]; then echo 'ruff 0.17.6'; exit 0; fi
case "$*" in
  *--show-files*) echo pkg/linked.py ;;
  *) echo '[]' ;;
esac
"#,
    );
    let r = p.run(&p.unit(Tool::Ruff, &["pkg"], &[]));
    assert_eq!(r.status(), Status::NotRun);
    assert!(r.problems()[0].cause.contains("app/pkg/linked.py"));
}

#[test]
fn a_supported_file_does_not_hide_another_entries_unsupported_inputs() {
    let p = Project::new(
        Tool::Oxfmt,
        &[
            ("app/format/a.ts", "const a = 1;\n"),
            ("app/image/a.png", "image data\n"),
        ],
    );
    let r = p.run(&p.unit(Tool::Oxfmt, &["format", "image"], &[]));
    assert_eq!(r.status(), Status::NotRun);
    assert_eq!(codes(&r), ["FG9007"]);
    assert!(r.problems()[0].cause.contains("`image`"));
}

#[test]
fn mypy_cannot_claim_coverage_from_git_when_it_discovered_no_source() {
    let p = Project::new(Tool::Mypy, &[("app/pkg/a.py", "pass\n")]);
    p.set(
        "fake.sh",
        "if [ \"$1\" = --version ]; then echo 'mypy 2.4.1 (compiled: yes)'; fi\n",
    );
    let r = p.run(&p.unit(Tool::Mypy, &["pkg"], &[]));
    assert_eq!(r.status(), Status::NotRun);
    assert_eq!(codes(&r), ["FG9007"]);
}

#[test]
fn tsc_checks_the_files_its_project_selects_instead_of_the_git_candidates() {
    let p = Project::new(
        Tool::Tsc,
        &[
            ("app/a.ts", "const a = 1;\n"),
            ("app/b.ts", "const b = 1;\n"),
            ("app/tsconfig.json", "{}\n"),
        ],
    );
    let r = p.run(&p.unit(Tool::Tsc, &[], &[]));
    assert_eq!(r.status(), Status::Passed, "{:?}", r.problems());
    assert_eq!(r.checked(), 1);
    assert!(p.calls().contains("--listFilesOnly"));
}

#[test]
fn an_alternative_formatter_ignore_list_cannot_hide_an_eligible_file() {
    let p = Project::new(Tool::Oxfmt, &[("app/src/a.ts", "let x = 1;\n")]);
    p.set("rules.ignore", "");
    std::fs::write(p.root().join("app/src/git-ignored.ts"), "let y = 1;\n").expect("file");
    p.set("fake.sh", r#"
if [ "$1" = --version ]; then echo 'Version: 0.80.0'; exit 0; fi
n=1
case "$*" in *' src') n=2 ;; esac
printf 'Checking formatting...\n\nAll matched files use the correct format.\nFinished in 1ms on %s files using 1 threads.\n' "$n"
"#);
    let r = p.run(&p.unit(Tool::Oxfmt, &["src"], &["--ignore-path=rules.ignore"]));
    assert_eq!(r.status(), Status::NotRun);
    assert_eq!(codes(&r), ["FG9004"]);
}

#[test]
fn ruff_checks_native_glob_matches_that_git_does_not_list() {
    let p = Project::new(Tool::Ruff, &[("app/pkg/a.py", "x = 1\n")]);
    std::fs::write(p.root().join("app/pkg/ignored.py"), "bad\n").expect("ignored file");
    let got = p.run(&p.unit(Tool::Ruff, &["pkg/*.py"], &[]));
    assert_eq!(got.status(), Status::Failed, "{:?}", got.problems());
    assert_eq!(got.checked(), 2);
    assert_eq!(
        got.findings()[0].file.as_deref(),
        Some("app/pkg/ignored.py")
    );
}

#[test]
fn a_ruff_listing_alone_cannot_prove_toml_was_checked() {
    let p = Project::new(Tool::Ruff, &[("app/pyproject.toml", "[tool.ruff]\n")]);
    p.set("state", "skip-toml");
    let got = p.run(&p.unit(Tool::Ruff, &["pyproject.toml"], &[]));
    assert_eq!(got.status(), Status::NotRun);
    assert_eq!(got.checked(), 0);
}

#[test]
fn a_project_below_node_modules_keeps_its_own_typescript_inputs() {
    let temp = tempfile::tempdir().expect("temp");
    let root = temp.path().join("node_modules/my-project");
    std::fs::create_dir_all(&root).expect("dir");
    let input = root.join("file.ts");
    std::fs::write(&input, "").expect("source");
    let place = fastgate_diag::findings::finding::Place {
        root: &root,
        cwd: &root,
    };
    let result = fastgate_lint::inputs::listed(Tool::Tsc, input.to_str().expect("path"), place);
    assert_eq!(result.expect("valid file in project"), ["file.ts"]);
}

#[test]
fn mypy_propagates_a_verified_import_error_and_refuses_an_outside_one() {
    let p = Project::new(
        Tool::Mypy,
        &[
            ("app/pkg/a.py", "import helper"),
            ("app/helper.py", "x = 1"),
        ],
    );
    for (path, expected) in [
        ("helper.py", Status::Failed),
        ("../../outside.py", Status::NotRun),
    ] {
        p.set("fake.sh", &format!(r#"
if [ "$1" = --version ]; then echo 'mypy 2.4.1 (compiled: yes)'; exit 0; fi
echo "LOG:  Found source: BuildSource(path='pkg/a.py', module='a', has_text=False, base_dir='pkg', followed=False)" >&2
echo "LOG:  Parsing {path} (helper)" >&2
echo 'LOG:  Build finished in 0.001 seconds with 2 modules, and 1 errors' >&2
echo '{{"file":"{path}","line":1,"column":0,"message":"incompatible type","severity":"error","code":"assignment"}}'
exit 1
"#));
        let result = p.run(&p.unit(Tool::Mypy, &["pkg"], &[]));
        assert_eq!(result.status(), expected, "{:?}", result.problems());
        if expected == Status::Failed {
            assert_eq!(result.findings()[0].file.as_deref(), Some("app/helper.py"));
        }
    }
}

#[test]
fn tsc_uses_the_checks_inventory_for_installed_project_diagnostics() {
    let p = Project::new(
        Tool::Tsc,
        &[("app/a.ts", ""), ("app/node_modules/lib/index.d.ts", "")],
    );
    p.set(
        "fake.sh",
        r#"
if [ "$1" = --version ]; then echo 'Version 7.0.2'; exit 0; fi
case "$*" in *--showConfig*) echo '{"compilerOptions":{}}'; exit 0 ;; esac
case "$*" in
  *--listFilesOnly*) printf '%s\n' "$(pwd)/a.ts" "$(pwd)/node_modules/lib/index.d.ts"; exit 0 ;;
esac
echo "node_modules/lib/index.d.ts(1,1): error TS2322: incompatible type"
printf '%s\n' "$(pwd)/a.ts" "$(pwd)/node_modules/lib/index.d.ts"
exit 1
"#,
    );
    let result = p.run(&p.unit(Tool::Tsc, &[], &[]));
    assert_eq!(result.status(), Status::Failed, "{:?}", result.problems());
    assert_eq!(result.checked(), 1);
    assert_eq!(
        result.findings()[0].file.as_deref(),
        Some("app/node_modules/lib/index.d.ts")
    );
}

#[test]
fn a_linked_config_cannot_certify_a_check() {
    let p = Project::new(Tool::Ruff, &[("app/pkg/a.py", "pass\n")]);
    p.set("policy.txt", "bad");
    std::os::unix::fs::symlink("policy.txt", p.root().join("app/policy-link.toml")).expect("link");
    let got = p.run(&p.unit(Tool::Ruff, &["pkg"], &["--config", "policy-link.toml"]));
    assert_eq!(got.status(), Status::NotRun);
    assert!(
        got.problems()[0]
            .cause
            .contains("not a regular config file")
    );
    assert!(p.calls().is_empty());
}

#[test]
fn tsc_rejects_missing_dependencies_and_malformed_inventory_records() {
    let p = Project::new(
        Tool::Tsc,
        &[("app/a.ts", ""), ("app/node_modules/lib/index.d.ts", "")],
    );
    p.set(
        "fake.sh",
        r#"
if [ "$1" = --version ]; then echo 'Version 7.0.2'; exit 0; fi
case "$*" in *--showConfig*) echo '{"compilerOptions":{}}'; exit 0 ;; esac
echo "$(pwd)/a.ts"
case "$*" in
  *--listFilesOnly*) echo "$(pwd)/node_modules/lib/index.d.ts" ;;
  *) if [ "$(cat state)" = malformed ]; then
       echo "$(pwd)/node_modules/lib/index.d.ts(0,1): error TS2322: bad location"
     fi ;;
esac
"#,
    );
    for state in ["missing", "malformed"] {
        p.set("state", state);
        let result = p.run(&p.unit(Tool::Tsc, &[], &[]));
        assert_eq!(
            result.status(),
            Status::NotRun,
            "{state}: {:?}",
            result.problems()
        );
        assert_eq!(codes(&result), ["FG9004"]);
    }
}

#[test]
fn a_linked_config_in_an_extends_chain_cannot_certify_a_check() {
    let p = Project::new(
        Tool::Ruff,
        &[
            ("app/pkg/a.py", "pass\n"),
            ("app/pkg/ruff.toml", r#"extend = "../shared.toml""#),
        ],
    );
    p.set("policy.txt", "line-length = 90");
    std::os::unix::fs::symlink("policy.txt", p.root().join("app/shared.toml")).expect("link");
    let got = p.run(&p.unit(Tool::Ruff, &["pkg"], &[]));
    assert_eq!(got.status(), Status::NotRun, "{:?}", got.problems());
    assert!(
        got.problems()[0]
            .cause
            .contains("not a regular config file")
    );
    assert!(p.calls().is_empty());
}

#[test]
fn a_mypy_glob_cannot_pass_when_the_report_omits_a_supplied_file() {
    let p = Project::new(
        Tool::Mypy,
        &[("app/pkg/a.py", "pass\n"), ("app/pkg/b.py", "pass\n")],
    );
    let result = p.run(&p.unit(Tool::Mypy, &["pkg/*.py"], &[]));
    assert!(
        p.calls().contains("pkg/a.py pkg/b.py"),
        "both operands must reach the checker"
    );
    assert_eq!(result.status(), Status::NotRun);
    assert!(
        result.problems()[0]
            .cause
            .contains("omitted a supplied operand")
    );
}

#[test]
fn an_incomplete_config_watch_cannot_certify_a_check() {
    for config in [
        r#"{"extends":"@missing/project-config"}"#,
        r#"{"extends":"./absent"}"#,
        r#"{"extends":"./broken"}"#,
    ] {
        let p = Project::new(
            Tool::Tsc,
            &[
                ("app/a.ts", "const a = 1;"),
                ("app/tsconfig.json", config),
                ("app/broken.json", "{"),
            ],
        );
        let result = p.run(&p.unit(Tool::Tsc, &[], &[]));
        assert_eq!(
            result.status(),
            Status::NotRun,
            "{config}: {:?}",
            result.problems()
        );
        assert!(
            result.problems()[0]
                .cause
                .contains("config watch is incomplete")
        );
        assert!(p.calls().is_empty());
    }
}

/// The configs that stop a TypeScript unit when its own call reads them.
const BROKEN: [&str; 3] = [
    "{",
    r#"{"extends":"./missing"}"#,
    r#"{"extends":"@missing/config"}"#,
];

#[test]
fn a_broken_config_that_tsc_does_not_read_stops_no_unit() {
    for config in BROKEN {
        let p = Project::new(
            Tool::Tsc,
            &[
                ("app/a.ts", "const a = 1;"),
                ("app/tsconfig.json", "{}"),
                ("app/fixtures/tsconfig.json", config),
                ("app/fixtures/a.ts", ""),
                ("other/tsconfig.json", config),
                ("tsconfig.json", config),
            ],
        );
        std::os::unix::fs::symlink("fixtures", p.root().join("app/link")).unwrap();
        let linked = p.root().join("app/fixtures/deep");
        std::fs::create_dir(&linked).unwrap();
        std::os::unix::fs::symlink("../tsconfig.json", linked.join("tsconfig.json")).unwrap();
        p.set("fixtures/deep/a.ts", "");
        let mut unit = p.unit(Tool::Tsc, &[], &[]);
        let nearest = p.run(&unit);
        assert_eq!(nearest.status(), Status::Passed, "{:?}", nearest.problems());
        // A unit that names its project does not read the `tsconfig.json` beside it.
        p.set("tsconfig.json", config);
        p.set("tsconfig.build.json", "{}");
        unit.project_file = Some("tsconfig.build.json".into());
        let named = p.run(&unit);
        assert_eq!(named.status(), Status::Passed, "{:?}", named.problems());
    }
}

#[test]
fn a_unit_without_a_project_takes_the_nearest_config_above_it() {
    for config in BROKEN {
        let p = Project::new(
            Tool::Tsc,
            &[("app/a.ts", "const a = 1;"), ("tsconfig.json", config)],
        );
        let result = p.run(&p.unit(Tool::Tsc, &[], &[]));
        assert_eq!(codes(&result), ["FG9004"], "{config}");
        let cause = &result.problems()[0].cause;
        assert!(
            cause.contains("incomplete for `tsconfig.json`: "),
            "{cause}"
        );
        assert!(p.calls().is_empty());
    }
}

#[test]
fn a_nearer_config_that_appears_while_tsc_runs_stops_the_check() {
    let p = Project::new(
        Tool::Tsc,
        &[("app/a.ts", "const a = 1;"), ("tsconfig.json", "{}")],
    );
    let unit = p.unit(Tool::Tsc, &[], &[]);
    assert_eq!(p.run(&unit).status(), Status::Passed);
    let native = crate::common::fake(Tool::Tsc)
        .replace("exit 0 ;; esac", "echo {} > tsconfig.json; exit 0 ;; esac");
    p.set("fake.sh", &native);
    assert_eq!(p.run(&unit).status(), Status::NotRun);
}

#[test]
fn a_refused_chain_names_the_config_at_fault_and_the_reason() {
    let p = Project::new(
        Tool::Tsc,
        &[
            ("app/a.ts", "const a = 1;"),
            ("app/tsconfig.json", r#"{"extends":"./base.json"}"#),
            ("app/base.json", r#"{"extends":"@missing/config"}"#),
        ],
    );
    let result = p.run(&p.unit(Tool::Tsc, &[], &[]));
    let cause = &result.problems()[0].cause;
    let said =
        "incomplete for `app/tsconfig.json`: `app/base.json`: a package-form TypeScript extends";
    assert!(cause.contains(said), "{cause}");
}

/// What a referenced project checks is not in the report, so its configs cannot matter to a pass.
#[test]
fn a_project_with_references_is_never_certified() {
    let p = Project::new(
        Tool::Tsc,
        &[
            ("app/a.ts", "const a = 1;"),
            (
                "app/tsconfig.json",
                r#"{"references":[{"path":"../other"}]}"#,
            ),
            ("other/tsconfig.json", "{"),
        ],
    );
    let options = r#"{"compilerOptions":{}"#;
    let shown = format!(r#"{options},"references":[{{"path":"../other"}}]"#);
    p.set(
        "fake.sh",
        &crate::common::fake(Tool::Tsc).replace(options, &shown),
    );
    let result = p.run(&p.unit(Tool::Tsc, &[], &[]));
    assert_eq!(codes(&result), ["FG9004"]);
    let cause = &result.problems()[0].cause;
    assert!(cause.contains("a referenced project"), "{cause}");
}

#[test]
fn only_the_configs_above_its_folder_can_stop_mypy() {
    let plugins = "[tool.mypy]\nplugins = ['late']\n";
    for config in ["[", plugins] {
        let source = ("app/pkg/a.py", "pass\n");
        let p = Project::new(
            Tool::Mypy,
            &[
                source,
                ("app/pkg/pyproject.toml", config),
                ("app/pkg/mypy.ini", "[mypy]\nplugins = late\n"),
            ],
        );
        let unit = p.unit(Tool::Mypy, &["pkg"], &[]);
        let beside = p.run(&unit);
        assert_eq!(beside.status(), Status::Passed, "{:?}", beside.problems());
        let p = Project::new(Tool::Mypy, &[source, ("pyproject.toml", config)]);
        let above = p.run(&unit);
        assert_eq!(above.status(), Status::NotRun, "{config}");
    }
}

#[test]
fn a_typescript_manifest_in_extends_must_have_a_complete_chain() {
    let p = Project::new(
        Tool::Tsc,
        &[
            ("app/a.ts", "const a = 1;"),
            ("app/tsconfig.json", r#"{"extends":"./package.json"}"#),
            ("app/package.json", r#"{"extends":"./missing.json"}"#),
        ],
    );
    let result = p.run(&p.unit(Tool::Tsc, &[], &[]));
    assert_eq!(codes(&result), ["FG9004"]);
    assert!(
        result.problems()[0]
            .cause
            .contains("config watch is incomplete")
    );
    assert!(p.calls().is_empty());
}

#[test]
fn explicit_files_and_glob_prefixes_keep_unrelated_folders_out_of_discovery() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let p = Project::new(Tool::Ruff, &[("app/pkg/a.py", "x = 1\n")]);
    let unrelated = p.root().join("app/unrelated");
    fs::create_dir(&unrelated).expect("unrelated fixture");
    fs::set_permissions(&unrelated, fs::Permissions::from_mode(0o000)).expect("hide folder");
    let measured: Vec<_> = ["pkg/a.py", "pkg/*.py"]
        .into_iter()
        .map(|path| {
            p.clear_calls();
            let result = p.run(&p.unit(Tool::Ruff, &[path], &[]));
            (result, p.calls())
        })
        .collect();
    fs::set_permissions(unrelated, fs::Permissions::from_mode(0o700)).expect("restore folder");
    for ((result, calls), operand) in measured.into_iter().zip(["pkg/a.py", "pkg"]) {
        assert_eq!(result.status(), Status::Passed, "{:?}", result.problems());
        assert!(
            calls
                .lines()
                .any(|line| line.contains("--show-files") && line.ends_with(operand)),
            "{calls}"
        );
    }
}

#[test]
fn a_large_oxlint_glob_keeps_one_warning_budget_across_batches() {
    let mut p = Project::new(Tool::Oxlint, &[]);
    for index in 0..480 {
        let path = format!("app/src/{index:03}{}.ts", "a".repeat(210));
        let input = if index == 0 || index == 479 {
            "warn"
        } else {
            "let x = 1;"
        };
        p.put(&path, input);
    }
    let r = p.run(&p.unit(Tool::Oxlint, &["src/*.ts"], &["--max-warnings=1"]));
    assert_eq!(r.status(), Status::Failed, "{:?}", r.problems());
    assert_eq!(r.checked(), 480);
    let calls = p.calls();
    let reports = calls
        .lines()
        .filter(|line| line.contains("-f json"))
        .count();
    assert_eq!(reports, 2);
    let warnings = r
        .findings()
        .iter()
        .filter(|f| f.rule.as_deref() == Some("max-warnings"))
        .count();
    assert_eq!(warnings, 1);
}

#[test]
fn oxlint_batches_keep_the_warning_limit_from_native_config() {
    let mut p = Project::new(Tool::Oxlint, &[]);
    for index in 0..480 {
        let path = format!("app/src/{index:03}{}.ts", "a".repeat(210));
        p.put(
            &path,
            if index == 0 || index == 479 {
                "warn"
            } else {
                "let x = 1;"
            },
        );
    }
    p.set(".oxlintrc.json", r#"{"options":{"maxWarnings":1}}"#);
    let r = p.run(&p.unit(Tool::Oxlint, &["src/*.ts"], &[]));
    assert_eq!(r.status(), Status::Failed, "{:?}", r.problems());
    assert_eq!(r.checked(), 480);
    assert!(
        r.findings()
            .iter()
            .any(|finding| finding.rule.as_deref() == Some("max-warnings"))
    );
    let calls = p.calls();
    assert_eq!(
        calls
            .lines()
            .filter(|line| line.contains("-f json"))
            .count(),
        2
    );
}

#[test]
fn a_warning_free_oxlint_batch_does_not_probe_the_warning_policy() {
    let p = Project::new(Tool::Oxlint, &[("app/src/a.ts", "let x = 1;\n")]);
    let result = p.run(&p.unit(Tool::Oxlint, &["src"], &[]));
    assert_eq!(result.status(), Status::Passed, "{:?}", result.problems());
    assert_eq!(result.checked(), 1);
    assert!(!p.calls().contains("--print-config"), "{}", p.calls());
}

#[test]
fn a_single_oxlint_batch_uses_native_warnings_and_refuses_an_unreadable_report() {
    let p = Project::new(Tool::Oxlint, &[("app/src/a.ts", "warn\n")]);
    p.set(".oxlintrc.json", r#"{"options":{"maxWarnings":0}}"#);
    let unit = p.unit(Tool::Oxlint, &["src"], &[]);
    let report = p.run(&unit);
    assert_eq!(report.status(), Status::Failed, "{:?}", report.problems());
    assert_eq!(report.checked(), 1);
    assert_eq!(
        p.calls()
            .lines()
            .filter(|line| line.contains("-f json"))
            .count(),
        1
    );
    assert!(
        report
            .findings()
            .iter()
            .any(|f| f.rule.as_deref() == Some("max-warnings"))
    );

    p.set(
        "fake.sh",
        r#"
case "$1" in
  --version) echo 'Version: 1.95.0' ;;
  --print-config) echo '{"rules":{},"options":{"maxWarnings":0}}' ;;
  *) case "$*" in *--debug=files*) echo src/a.ts ;; *) echo '{}' ;; esac ;;
esac
"#,
    );
    let incomplete = p.run(&unit);
    assert_eq!(incomplete.status(), Status::NotRun);
    assert_eq!(codes(&incomplete), ["FG9004"]);
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "its 3 KiB paths pass the 1024-byte path limit of macOS"
)]
fn individually_small_oxlint_batches_can_exhaust_their_units_report_budget() {
    let mut p = Project::new(Tool::Oxlint, &[]);
    // Long shared path components reach the command-line batch limit with fewer files.
    let folder = vec!["a".repeat(218); 15].join("/");
    for index in 0..90 {
        let path = format!("app/src/{folder}/{index:04}.ts");
        let text = if index % 32 == 0 {
            "warn"
        } else {
            "let x = 1;"
        };
        p.put(&path, text);
    }
    let result = crate::common::run_one(
        &p.unit(Tool::Oxlint, &["src/**/*.ts"], &[]),
        Ctx {
            root: p.root(),
            project_files: &p.files,
            threads: 1,
            limit: std::time::Duration::from_secs(30),
            control: Control {
                report_limits: Some(ReportLimits {
                    bytes: 1 << 20,
                    findings: 2,
                }),
                ..Control::default()
            },
        },
        1,
    );
    assert_eq!(result.status(), Status::NotRun, "{:?}", result.problems());
    assert_eq!(codes(&result), ["FG9015"]);
    assert_eq!(
        p.calls()
            .lines()
            .filter(|line| line.contains("-f json"))
            .count(),
        3
    );
    assert!(result.findings().is_empty());
}
