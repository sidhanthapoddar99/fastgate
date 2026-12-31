//! Run boundaries for unit operands and pre-launch input evidence.

use crate::common;
use crate::common::{Project, codes};
use fastgate_diag::findings::Status;
use fastgate_workspace::check::Tool;

#[test]
fn whole_unit_tools_refuse_even_a_single_extra_argument_before_launch() {
    for (tool, paths, args) in [
        (Tool::Mypy, &["pkg/a.py"][..], &["-1"][..]),
        (Tool::Ty, &["pkg/a.py"][..], &["--watch"][..]),
        (Tool::Tsc, &[][..], &["--strict"][..]),
    ] {
        let p = Project::new(
            tool,
            &[("app/pkg/a.py", ""), ("app/-1", ""), ("app/a.ts", "")],
        );
        let unit = p.unit(tool, paths, args);
        let result = p.run(&unit);
        assert_eq!(codes(&result), ["FG9008"]);
        assert!(result.problems()[0].cause.starts_with(&unit.name));
        assert!(p.calls().is_empty());
    }
}

#[test]
fn a_launcher_cannot_supply_a_whole_unit_tool_or_its_operands() {
    let p = Project::new(Tool::Mypy, &[("app/pkg/a.py", ""), ("app/-1", "")]);
    let mut unit = p.unit(Tool::Mypy, &["pkg/a.py"], &[]);
    for launcher in [
        &["sh", "fake.sh", "-1"][..],
        &["sh", "./mypy", "-1"],
        &["./mypy", "-1"],
    ] {
        unit.launcher = launcher.iter().map(|word| (*word).into()).collect();
        let result = p.run(&unit);
        assert_eq!(codes(&result), ["FG9008"], "{launcher:?}");
        assert!(result.problems()[0].cause.starts_with(&unit.name));
        assert_eq!(p.calls(), "");
    }
}

#[test]
fn a_python_walk_only_credits_the_sources_it_names() {
    for tool in [Tool::Mypy, Tool::Ty] {
        let files = [
            ("app/pkg/a.py", "pass\n"),
            ("app/pkg/b.py", "pass\n"),
            ("app/pkg/notes.txt", ""),
            ("app/other.py", ""),
        ];
        let p = Project::new(tool, &files);
        let result = p.run(&p.unit(tool, &["pkg"], &[]));
        assert_eq!(result.status(), Status::Passed, "{result:?}");
        assert_eq!((result.files(), result.checked()), (2, 1));
        assert_eq!(result.left_out().len(), 1);
        assert!(result.left_out().contains("app/pkg/b.py"));
    }
}

#[test]
fn one_mypy_root_record_cannot_name_two_supplied_paths() {
    let p = Project::new(Tool::Mypy, &[("app/pkg/a.py", ""), ("app/pkg/b.py", "")]);
    let fake = common::fake(Tool::Mypy).replace("path='pkg/a.py'", r"path='pkg/a.py\x0apkg/b.py'");
    p.set("fake.sh", &fake);
    let result = p.run(&p.unit(Tool::Mypy, &["pkg/*.py"], &[]));
    assert_eq!(codes(&result), ["FG9004"]);
}

#[test]
fn a_candidate_missing_from_native_discovery_still_has_its_baseline_checked() {
    let p = Project::new(Tool::Ruff, &[("app/pkg/a.py", "x = 1\n")]);
    p.set("pkg/ignored.py", "x = 1\n");
    let clean = p.run(&p.unit(Tool::Ruff, &["pkg"], &[]));
    assert_eq!(clean.status(), Status::Passed);
    p.set(
        "fake.sh",
        &common::fake(Tool::Ruff).replace(
            "then cat version.txt",
            "then rm pkg/ignored.py; cat version.txt",
        ),
    );
    let changed = p.run(&p.unit(Tool::Ruff, &["pkg"], &[]));
    assert_eq!(codes(&changed), ["FG9013"]);
    assert!(
        changed.problems()[0]
            .cause
            .contains("candidate disappeared")
    );
}

#[test]
fn mypy_cannot_pass_after_parsing_a_local_import_without_a_baseline() {
    let p = Project::new(Tool::Mypy, &[("app/pkg/a.py", "import helper")]);
    p.set("helper.py", "x = 1");
    let fake = common::fake(Tool::Mypy).replace(
        "echo \"LOG:  Build finished in 0.001 seconds with 1 modules, and 0 errors\"",
        "echo 'LOG:  Parsing helper.py (helper)' >&2\n\
         echo 'LOG:  Build finished in 0.001 seconds with 2 modules, and 0 errors'",
    );
    p.set("fake.sh", &fake);
    let result = p.run(&p.unit(Tool::Mypy, &["pkg"], &[]));
    assert_eq!(codes(&result), ["FG9004"]);
    assert!(
        result.problems()[0]
            .cause
            .contains("no pre-launch observation")
    );
}

#[test]
fn mypy_namespace_directories_keep_their_prelaunch_identity() {
    let p = Project::new(
        Tool::Mypy,
        &[
            ("app/pkg/a.py", "import namespace"),
            ("app/namespace/a.py", ""),
        ],
    );
    let fake = common::fake(Tool::Mypy).replace(
        "echo \"LOG:  Build finished in 0.001 seconds with 1 modules, and 0 errors\"",
        "echo 'LOG:  Parsing namespace (namespace)' >&2\n\
         echo 'LOG:  Build finished in 0.001 seconds with 2 modules, and 0 errors'",
    );
    let unit = p.unit(Tool::Mypy, &["pkg"], &[]);
    p.set("fake.sh", &fake);
    assert_eq!(p.run(&unit).status(), Status::Passed);
    p.set(
        "fake.sh",
        &fake.replace(
            "then echo \"mypy",
            "then touch namespace/ignored.py; echo \"mypy",
        ),
    );
    let result = p.run(&unit);
    assert_eq!(codes(&result), ["FG9004"]);
    assert_eq!(result.status(), Status::NotRun);
}

#[test]
fn a_named_typescript_project_uses_its_config_chain_in_every_phase() {
    let p = Project::new(Tool::Tsc, &[("app/a.ts", "")]);
    p.set("package.json", r#"{"extends":"./base.json"}"#);
    let mut unit = p.unit(Tool::Tsc, &[], &[]);
    unit.project_file = Some("package.json".into());
    let result = p.run(&unit);
    assert_eq!(codes(&result), ["FG9004"]);
    assert!(
        result.problems()[0]
            .cause
            .contains("config watch is incomplete")
    );
    assert!(p.calls().is_empty());
    p.set("base.json", "{}");
    assert_eq!(p.run(&unit).status(), Status::Passed);
    let calls = p.calls();
    let phases: Vec<_> = calls
        .lines()
        .filter(|line| line.contains("--project") && line.contains("package.json"))
        .collect();
    assert_eq!(phases.len(), 3, "{calls}");
    for (call, flag) in phases
        .into_iter()
        .zip(["--listFilesOnly", "--showConfig", "--listFiles "])
    {
        assert!(call.contains(flag), "{call}");
    }
}

#[test]
fn mypy_cannot_lose_an_ignored_member_of_a_directory_operand() {
    let p = Project::new(Tool::Mypy, &[("app/pkg/a.py", "")]);
    p.set("pkg/ignored.py", "");
    let native =
        common::fake(Tool::Mypy).replace("then echo \"mypy", "then rm pkg/ignored.py; echo \"mypy");
    p.set("fake.sh", &native);
    let result = p.run(&p.unit(Tool::Mypy, &["pkg"], &[]));
    assert_eq!(codes(&result), ["FG9013"]);
    assert!(result.problems()[0].cause.contains("candidate disappeared"));
}

#[test]
fn a_new_member_after_native_discovery_stops_the_check() {
    let p = Project::new(Tool::Ruff, &[("app/pkg/a.py", "")]);
    let native = common::fake(Tool::Ruff)
        .replace("done; exit 0; fi", "done; touch pkg/added.py; exit 0; fi");
    p.set("fake.sh", &native);
    let result = p.run(&p.unit(Tool::Ruff, &["pkg"], &[]));
    assert_eq!(codes(&result), ["FG9013"]);
    assert!(result.problems()[0].cause.contains("candidate appeared"));
}

#[test]
fn mypy_can_report_a_directory_whose_sources_are_all_ignored() {
    let p = Project::new(Tool::Mypy, &[]);
    std::fs::create_dir(p.root().join("app/pkg")).expect("ignored directory");
    p.set("pkg/a.py", "x = 1\n");
    let native = common::fake(Tool::Mypy).replace(
        r#"echo "LOG:  Build finished in 0.001 seconds with 1 modules, and 0 errors""#,
        "echo 'LOG:  Parsing pkg (pkg)' >&2\necho 'LOG:  Build finished in 0.001 seconds with 2 modules, and 0 errors'",
    );
    p.set("fake.sh", &native);
    let result = p.run(&p.unit(Tool::Mypy, &["pkg"], &[]));
    assert_eq!(result.status(), Status::Passed, "{:?}", result.problems());
    assert_eq!(result.checked(), 1);
}

#[test]
fn a_source_created_by_the_version_probe_cannot_be_credited() {
    let p = Project::new(Tool::Mypy, &[("app/pkg/b.py", "")]);
    let native =
        common::fake(Tool::Mypy).replace("then echo \"mypy", "then touch pkg/a.py; echo \"mypy");
    p.set("fake.sh", &native);
    let result = p.run(&p.unit(Tool::Mypy, &["pkg"], &[]));
    assert_eq!(codes(&result), ["FG9004", "FG9013"]);
    assert!(result.problems()[1].cause.contains("candidate appeared"));
}

#[test]
fn mypy_config_is_checked_inside_the_final_authorization() {
    for existing in [true, false] {
        let (p, result) = change_during_mypy_authorization(existing, "mypy.ini");
        assert_eq!(result.status(), Status::NotRun, "existing = {existing}");
        assert!(
            result.problems().iter().any(|diagnostic| {
                diagnostic.code.id == "FG9013"
                    && diagnostic
                        .cause
                        .contains("mypy's verified config changed before launch")
            }),
            "{:?}",
            result.problems()
        );
        assert_eq!(p.calls(), "argv: --version\n");
        assert!(!p.root().join("app/plugin.loaded").exists());
    }
}

#[test]
fn unrelated_creation_does_not_look_like_a_new_mypy_config() {
    let (p, result) = change_during_mypy_authorization(false, "unrelated.txt");
    assert_eq!(result.status(), Status::Passed, "{:?}", result.problems());
    assert!(p.root().join("app/plugin.loaded").exists());
}

fn change_during_mypy_authorization(
    existing: bool,
    name: &str,
) -> (Project, fastgate_diag::findings::UnitResult) {
    use fastgate_exec::process::owned::WorkPhase;
    use fastgate_lint::{Control, Ctx};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let p = Project::new(Tool::Mypy, &[("app/pkg/a.py", "")]);
    if existing {
        p.set("mypy.ini", "[mypy]\n");
    }
    p.set(
        "fake.sh",
        &common::fake(Tool::Mypy).replace(
            "if [ -f pkg/a.py ]; then",
            "touch plugin.loaded\nif [ -f pkg/a.py ]; then",
        ),
    );
    let handoffs = AtomicUsize::new(0);
    let authorize = |phase, _, allow: &mut dyn FnMut() -> fastgate_diag::Result<()>| {
        if phase == WorkPhase::Handoff && handoffs.fetch_add(1, Ordering::Relaxed) == 1 {
            p.set(name, "[mypy]\nplugins = late_plugin\n");
        }
        allow()
    };
    let result = common::run_one(
        &p.unit(Tool::Mypy, &["pkg"], &[]),
        Ctx {
            root: p.root(),
            project_files: &p.files,
            threads: 1,
            limit: std::time::Duration::from_secs(30),
            control: Control {
                before_child: Some(&authorize),
                ..Control::default()
            },
        },
        1,
    );
    assert_eq!(handoffs.into_inner(), 2);
    (p, result)
}

/// A unit looks only at the files it names. Every other tracked file is the command's to watch.
#[test]
fn a_unit_looks_at_no_tracked_file_outside_its_names() {
    use std::os::unix::fs::PermissionsExt;
    let mut p = Project::new(Tool::Ruff, &[("app/pkg/a.py", "x = 1\n")]);
    p.put("docs/closed/note.md", "one\n");
    let closed = p.root().join("docs/closed");
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read_dir(&closed).is_ok() {
        // This user reads through the closed mode, so no lookup there can fail.
        std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }
    let result = p.run(&p.unit(Tool::Ruff, &["pkg"], &[]));
    std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(result.status(), Status::Passed, "{:?}", result.problems());
}

#[test]
fn a_native_walk_skips_incidental_links_and_binds_a_listed_link() {
    use std::os::unix::fs::symlink;

    let mut p = Project::new(Tool::Ruff, &[("app/pkg/a.py", "pass\n")]);
    let other = tempfile::tempdir().unwrap();
    let outside = other.path().join("outside.py");
    std::fs::write(&outside, "bad\n").unwrap();
    for (name, target) in [
        ("another.py", std::path::Path::new("a.py")),
        ("linked", other.path()),
        ("outside.py", outside.as_path()),
    ] {
        let relative = format!("app/pkg/{name}");
        symlink(target, p.root().join(&relative)).unwrap();
        p.files.push(relative);
    }
    let run = || p.run(&p.unit(Tool::Ruff, &["pkg"], &[]));
    let skipped = run();
    assert_eq!(skipped.status(), Status::Passed, "{:?}", skipped.problems());
    let follow = common::fake(Tool::Ruff).replace("-type f", "! -type d");
    p.set("fake.sh", &follow);
    let red = run();
    assert_eq!(red.status(), Status::Failed, "{:?}", red.problems());
    let edit = follow.replace(
        "for f in $files; do\n",
        "echo pass > pkg/outside.py\nfor f in $files; do\n",
    );
    p.set("fake.sh", &edit);
    assert_eq!(codes(&run()), ["FG9013"]);
}

#[test]
fn a_formatter_gets_file_links_but_no_directory_operand() {
    let mut p = Project::new(Tool::Oxfmt, &[("app/pkg/a.ts", "ok\n")]);
    p.set("other.ts", "ugly\n");
    for (name, target) in [("file.ts", "../other.ts"), ("dir", "..")] {
        let relative = format!("app/pkg/{name}");
        std::os::unix::fs::symlink(target, p.root().join(&relative)).unwrap();
        p.files.push(relative);
    }
    let result = p.run(&p.unit(Tool::Oxfmt, &["pkg"], &[]));
    assert_eq!(result.status(), Status::Failed, "{:?}", result.problems());
    assert!(p.calls().contains("pkg/file.ts"));
    assert!(!p.calls().contains("pkg/dir"));
}

#[test]
fn a_native_walk_can_report_a_file_below_a_linked_folder() {
    let mut p = Project::new(Tool::Ruff, &[("app/pkg/a.py", "pass\n")]);
    let other = tempfile::tempdir().unwrap();
    std::fs::write(other.path().join("b.py"), "bad\n").unwrap();
    std::os::unix::fs::symlink(other.path(), p.root().join("app/pkg/more")).unwrap();
    p.files.push("app/pkg/more".into());
    let follow = common::fake(Tool::Ruff).replace("find \"$p\"", "find -L \"$p\"");
    p.set("fake.sh", &follow);
    let result = p.run(&p.unit(Tool::Ruff, &["pkg"], &[]));
    assert_eq!(result.status(), Status::Failed, "{:?}", result.problems());
    assert!(result.covered_paths().contains("app/pkg/more/b.py"));
}
