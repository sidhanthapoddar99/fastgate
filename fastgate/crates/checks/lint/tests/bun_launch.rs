//! A tsc that Bun starts runs the file fastgate resolved, never a package task of the same name.

use crate::common::Project;
use fastgate_diag::findings::Status;
use fastgate_workspace::check::{Tool, Unit};
use std::os::unix::fs::{PermissionsExt, symlink};

/// Bun's `run`: an explicit path runs that file; any other word names a package task first, as
/// Bun does when the package defines one, and that task is no checker.
const BUN: &str = r#"#!/bin/sh
printf 'bun: %s\n' "$*" >> bun.log
[ "$1" = run ] && shift
case "$1" in ./*|/*) exec sh "$@" ;; esac
echo 'a package task ran'
"#;

const TSC: &str = r#"
printf 'argv: %s\n' "$*" >> calls.log
if [ "$1" = "--version" ]; then echo 'Version 7.0.2'; exit 0; fi
case "$*" in *--showConfig*) echo '{"compilerOptions":{}}'; exit 0 ;; esac
echo "$PWD/a.ts"
"#;

/// A package `app` whose `node_modules/.bin/tsc` links to `tools/tsc`, outside the package but in
/// the checkout, started by Bun as `bun run <executable>`.
fn project(executable: Option<&str>) -> (Project, Unit) {
    let mut p = Project::new(
        Tool::Tsc,
        &[
            ("app/a.ts", "export const a = 1;\n"),
            ("app/tsconfig.json", "{}"),
            ("tools/tsc", TSC),
        ],
    );
    p.set("bun", BUN);
    let bun = p.root().join("app/bun");
    std::fs::set_permissions(&bun, std::fs::Permissions::from_mode(0o755)).expect("bun");
    let bin = p.root().join("app/node_modules/.bin");
    std::fs::create_dir_all(&bin).expect(".bin");
    symlink("../../../tools/tsc", bin.join("tsc")).expect("link");
    p.files.retain(|file| !file.starts_with("tools/"));
    // Bun would run a file of the tool's name in the package before its installed one.
    std::fs::remove_file(p.root().join("app/tsc")).expect("no same-name file");
    let mut unit = p.unit(Tool::Tsc, &[], &[]);
    unit.launcher = vec!["./bun".into(), "run".into()];
    unit.executable = executable.map(str::to_owned);
    (p, unit)
}

fn ran_tsc(p: &Project) -> String {
    let log = std::fs::read_to_string(p.root().join("app/bun.log")).unwrap_or_default();
    assert!(!log.is_empty(), "Bun started");
    log
}

#[test]
fn bun_runs_the_resolved_tsc_file_and_never_a_task_of_its_name() {
    for executable in [None, Some("node_modules/.bin/tsc")] {
        let (p, unit) = project(executable);
        let result = p.run(&unit);
        assert_eq!(result.status(), Status::Passed, "{:?}", result.problems());
        let log = ran_tsc(&p);
        assert!(
            log.lines()
                .all(|line| line.starts_with("bun: run ./node_modules/.bin/tsc ")),
            "{executable:?}: {log}"
        );
    }
}
