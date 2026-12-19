//! A `tsc` target runs as `bun check` when Bun 1.5 or later is found for the project, and stays on
//! tsc with a line that says why when it is not, or when the setup is one Bun cannot prove.

use super::Project;
use super::bun::BUN;
use crate::common::guard_off;
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;

/// The project with a fake Bun first on `PATH`, and its `tsc` target left to the default checker.
/// The fake prints `.git/bin/version` as its version, 1.5.0 when that is absent.
fn project() -> Project {
    let mut project = Project::new();
    let config = fs::read_to_string(project.root().join("fastgate.toml")).expect("the config");
    let config = config.replace("checker = 'tsc'", "checker = 'bun-check'");
    project.write("fastgate.toml", &config);
    crate::common::commit(project.root(), "the default checker");
    // Only a change gives a unit work.
    project.write("web/a.ts", "export const a = 2\n");
    let bin = project.root().join(".git/bin");
    let version = "if [ \"$1\" = --version ]; then cat \"$(dirname \"$0\")/version\" 2>/dev/null || echo 1.5.0; exit 0; fi\n\
                   if [ \"$1\" = -p ]; then echo 7.0.2; exit 0; fi\n";
    let fake = format!("#!/bin/sh\n{version}{BUN}");
    project.write(".git/bin/bun", &fake);
    fs::set_permissions(bin.join("bun"), fs::Permissions::from_mode(0o755)).expect("it runs");
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs = vec![bin];
    dirs.extend(std::env::split_paths(&path));
    project
        .env
        .push(("PATH", std::env::join_paths(dirs).expect("a PATH").into()));
    project
}

fn bun_calls(project: &Project) -> usize {
    let calls = fs::read_to_string(project.root().join(".git/bun.calls")).unwrap_or_default();
    calls.lines().count()
}

/// The lines of the FG9017 notes the command gave.
fn notes(doc: &Value) -> String {
    let text = doc.to_string();
    assert_eq!(text.contains("FG9017"), text.contains("`ts`"), "{doc:#}");
    text
}

#[test]
fn a_tsc_target_runs_as_bun_check_when_bun_1_5_is_found() {
    if guard_off() {
        return;
    }
    let project = project();
    let (doc, exit) = project.check("ts");
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(bun_calls(&project), 1, "{doc:#}");
    assert!(
        !notes(&doc).contains("FG9017"),
        "no note for a plain setup: {doc:#}"
    );
    assert!(doc.to_string().contains("bun-check"), "{doc:#}");
}

#[test]
fn the_project_can_keep_tsc() {
    if guard_off() {
        return;
    }
    let project = project();
    let config = fs::read_to_string(project.root().join("fastgate.toml")).expect("the config");
    project.write("fastgate.toml", &config.replace("'bun-check'", "'tsc'"));
    let (doc, exit) = project.check("ts");
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(bun_calls(&project), 0, "{doc:#}");
    assert!(!notes(&doc).contains("FG9017"), "{doc:#}");
}

#[test]
fn a_tsc_target_stays_on_tsc_and_says_why() {
    if guard_off() {
        return;
    }
    let cases: [(&str, &str, &str, &str); 4] = [
        (
            ".git/bin/version",
            "1.4.5\n",
            "Bun 1.4.5 has no bun check",
            "an old Bun",
        ),
        (
            ".bun-version",
            "1.5.1\n",
            "pins Bun 1.5.1",
            "another pinned Bun",
        ),
        (".pnp.cjs", "", "Plug'n'Play", "Yarn Plug'n'Play"),
        (
            "web/tsconfig.json",
            "{ \"references\": [{ \"path\": \"../lib\" }] }\n",
            "references",
            "project references",
        ),
    ];
    for (file, text, why, case) in cases {
        let project = project();
        project.write(file, text);
        let (doc, exit) = project.check("ts");
        assert_eq!(exit, 0, "{case}: {doc:#}");
        assert_eq!(bun_calls(&project), 0, "{case}: {doc:#}");
        let notes = notes(&doc);
        assert!(
            notes.contains("checks with tsc") && notes.contains(why),
            "{case}: {doc:#}"
        );
    }
}

#[test]
fn a_bun_check_warns_where_its_parity_with_tsc_is_weakest() {
    if guard_off() {
        return;
    }
    let project = project();
    project.write(
        "web/tsconfig.json",
        "{ \"compilerOptions\": { \"strict\": false } }\n",
    );
    project.write(
        "web/node_modules/typescript/package.json",
        "{ \"version\": \"7.1.0\" }\n",
    );
    let (doc, exit) = project.check("ts");
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(bun_calls(&project), 1, "{doc:#}");
    let notes = notes(&doc);
    assert!(notes.contains("strict is off"), "{doc:#}");
    assert!(
        notes.contains("TypeScript 7.0.2") && notes.contains("7.1.0"),
        "{doc:#}"
    );
}

#[test]
fn a_transform_plugin_stops_the_check() {
    if guard_off() {
        return;
    }
    let project = project();
    let plugins =
        "{ \"compilerOptions\": { \"plugins\": [{ \"transform\": \"typia/lib/transform\" }] } }\n";
    project.write("web/tsconfig.json", plugins);
    let (doc, exit) = project.check("ts");
    assert_eq!(exit, 3, "{doc:#}");
    assert_eq!(bun_calls(&project), 0, "{doc:#}");
    assert!(doc.to_string().contains("transform plugin"), "{doc:#}");
}

#[test]
fn a_gate_checks_a_tsc_target_with_bun_and_no_state() {
    if guard_off() {
        return;
    }
    let project = project();
    let out = project.run(&["gate", "--changed"]);
    let text = crate::common::stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    let calls = fs::read_to_string(project.root().join(".git/bun.calls")).unwrap_or_default();
    assert_eq!(calls, "cold\n", "{text}");
}
