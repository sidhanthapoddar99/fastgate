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
        allow().map(|()| None)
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

/// A unit's time is its tool's own. What a start waited until the machine had room is told apart.
#[test]
fn a_units_time_leaves_out_what_its_starts_waited_for_room() {
    use fastgate_diag::room::Room;
    use fastgate_exec::process::owned::WorkPhase;
    use fastgate_lint::{Control, Ctx};
    use std::sync::atomic::{AtomicBool, Ordering};

    let p = Project::new(Tool::Ruff, &[("app/pkg/a.py", "x = 1\n")]);
    let room = Room {
        waited_ms: 600_000,
        why: "memory is low".to_owned(),
    };
    let waited = AtomicBool::new(false);
    let check = |phase, _, allow: &mut dyn FnMut() -> fastgate_diag::Result<()>| {
        allow()?;
        let first = phase == WorkPhase::Preflight && !waited.swap(true, Ordering::Relaxed);
        Ok(first.then(|| room.clone()))
    };
    let control = Control {
        before_child: Some(&check),
        ..Control::default()
    };
    let ctx = Ctx {
        root: p.root(),
        project_files: &p.files,
        threads: 1,
        limit: std::time::Duration::from_secs(30),
        control,
    };
    let result = common::run_one(&p.unit(Tool::Ruff, &["pkg"], &[]), ctx, 1);
    assert_eq!(result.status(), Status::Passed, "{:?}", result.problems());
    assert_eq!(result.start_wait.as_ref(), Some(&room));
    assert_eq!(result.millis, 0, "ten minutes less than it took");
    let text = fastgate_diag::findings::report::text(&[result], "lint");
    let said = "  fastgate waited 600000 ms for room to start a command: memory is low\n";
    assert!(text.contains(said), "{text}");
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
