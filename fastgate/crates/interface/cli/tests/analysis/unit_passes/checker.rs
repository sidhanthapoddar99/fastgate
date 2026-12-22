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
    let config =
        crate::common::project_text(project.root().join("fastgate.toml")).expect("the config");
    let config = config.replace("checker = 'tsc'", "checker = 'bun-check'");
    project.write("fastgate.toml", &config);
    crate::common::commit(project.root(), "the default checker");
    // Only a change gives a unit work.
    project.write("web/a.ts", "export const a = 2\n");
    let bin = project.root().join(".git/bin");
    let version = "if [ \"$1\" = --version ]; then echo asked >> \"$(dirname \"$0\")/../bun.versions\"; \
                   if [ -e \"$(dirname \"$0\")/hang\" ]; then exec sleep 60; fi; \
                   if [ -e \"$(dirname \"$0\")/linger\" ]; then sleep 60 & fi; \
                   cat \"$(dirname \"$0\")/version\" 2>/dev/null || echo 1.5.0; exit 0; fi\n\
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

/// The lines of the FG9018 notes the command gave.
fn notes(doc: &Value) -> String {
    let text = doc.to_string();
    assert_eq!(text.contains("FG9018"), text.contains("`ts`"), "{doc:#}");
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
        !notes(&doc).contains("FG9018"),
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
    let config =
        crate::common::project_text(project.root().join("fastgate.toml")).expect("the config");
    project.write("fastgate.toml", &config.replace("'bun-check'", "'tsc'"));
    let (doc, exit) = project.check("ts");
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(bun_calls(&project), 0, "{doc:#}");
    assert!(!notes(&doc).contains("FG9018"), "{doc:#}");
    // The report still names the tsc it runs, as configured, since nothing verified it.
    let checker = doc["checkers"]["ts"].as_str().unwrap_or_default();
    assert!(
        checker.starts_with("tsc 7.0.2")
            && checker.contains("configured")
            && checker.contains("keeps tsc"),
        "{doc:#}"
    );
}

/// "No Bun on PATH" would send a person who has one to install another.
#[test]
fn a_bun_in_a_private_folder_is_not_started_and_the_note_names_the_folder() {
    if guard_off() {
        return;
    }
    let mut project = project();
    let private = project.root().join(".git/.cswap");
    fs::rename(project.root().join(".git/bin"), &private).expect("a private folder");
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs = std::iter::once(private).chain(std::env::split_paths(&path));
    let path = std::env::join_paths(dirs).expect("a PATH");
    project.env = vec![("PATH", path.into())];
    let (doc, exit) = project.check("ts");
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(bun_calls(&project), 0, "{doc:#}");
    let notes = notes(&doc);
    assert!(
        notes.contains(".git/.cswap") && notes.contains("holds `bun`"),
        "{doc:#}"
    );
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

/// Adds a `tsc` target `name` over the folder `name`, with `tsconfig` as its config.
fn add_unit(project: &Project, name: &str, tsconfig: &str) {
    let config =
        crate::common::project_text(project.root().join("fastgate.toml")).expect("the config");
    let unit = format!(
        "\n[target.{name}]\nboundary = 'fixture'\nrung = 'typecheck'\nlauncher = ['sh']\n\
         runner = 'tsc'\nroot = '{name}'\nexecutable = './tsc'\nversion = '7.0.2'\n\
         project-file = 'tsconfig.json'\nreads = ['{name}/**']\n"
    );
    project.write("fastgate.toml", &format!("{config}{unit}"));
    let tsc = fs::read_to_string(project.root().join("web/tsc")).expect("the fake tsc");
    project.write(&format!("{name}/tsc"), &tsc);
    project.write(&format!("{name}/tsconfig.json"), tsconfig);
    project.write(&format!("{name}/a.ts"), "export {}\n");
}

const TRANSFORM: &str =
    "{ \"compilerOptions\": { \"plugins\": [{ \"transform\": \"typia/lib/transform\" }] } }\n";

#[test]
fn an_unrelated_units_transform_plugin_stops_nothing() {
    if guard_off() {
        return;
    }
    let project = project();
    add_unit(&project, "other", TRANSFORM);
    let (doc, exit) = project.check("ts");
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(bun_calls(&project), 1, "{doc:#}");
    let (doc, exit) = project.check("other");
    assert_eq!(exit, 3, "the unit itself still stops: {doc:#}");
}

/// How often Bun was asked its version while `fastgate typecheck` checked the project, with
/// `twin` as a second unit over the same folder or not.
fn versions_asked(twin: bool) -> usize {
    let project = project();
    if twin {
        let config =
            crate::common::project_text(project.root().join("fastgate.toml")).expect("the config");
        let unit = config
            .split("[target.ts]")
            .nth(1)
            .and_then(|rest| rest.split("\n[").next())
            .expect("the ts target");
        project.write(
            "fastgate.toml",
            &format!("{config}\n[target.ts-again]{unit}\n"),
        );
    }
    let out = project.run(&["typecheck", "--json"]);
    let (doc, exit) = crate::common::document(&out);
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(bun_calls(&project), 1, "one check answers both: {doc:#}");
    let asked = fs::read_to_string(project.root().join(".git/bun.versions")).unwrap_or_default();
    asked.lines().count()
}

#[test]
fn bun_is_asked_its_version_once_for_the_units_of_a_folder() {
    if guard_off() {
        return;
    }
    assert_eq!(versions_asked(true), versions_asked(false));
}

#[test]
fn a_bun_that_never_answers_is_stopped_and_tsc_checks() {
    if guard_off() {
        return;
    }
    let project = project();
    project.write(".git/bin/hang", "");
    let started = std::time::Instant::now();
    let (doc, exit) = project.check("ts");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(40),
        "{doc:#}"
    );
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(bun_calls(&project), 0, "{doc:#}");
    assert!(notes(&doc).contains("within 5 seconds"), "{doc:#}");
}

#[test]
fn keeping_tsc_still_stops_on_a_transform_plugin_its_tsc_cannot_run() {
    if guard_off() {
        return;
    }
    let project = project();
    let config =
        crate::common::project_text(project.root().join("fastgate.toml")).expect("the config");
    project.write("fastgate.toml", &config.replace("'bun-check'", "'tsc'"));
    project.write("web/tsconfig.json", TRANSFORM);
    let (doc, exit) = project.check("ts");
    assert_eq!(exit, 3, "{doc:#}");
    assert!(doc.to_string().contains("transform plugin"), "{doc:#}");
}

#[test]
fn a_bun_whose_child_keeps_the_pipe_open_does_not_hang_the_choice() {
    if guard_off() {
        return;
    }
    let project = project();
    project.write(".git/bin/linger", "");
    let started = std::time::Instant::now();
    let (doc, exit) = project.check("ts");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(30),
        "{doc:#}"
    );
    assert_eq!(exit, 0, "{doc:#}");
    // Output still held open is no answer, as for every tool, so tsc checks.
    assert_eq!(bun_calls(&project), 0, "{doc:#}");
    assert!(notes(&doc).contains("kept its output open"), "{doc:#}");
}

/// A `typescript` package at `dir` in the project, patched or not, linked from the
/// `node_modules/.bin` beside it.
fn typescript_package(project: &Project, dir: &str, patched: bool) {
    let tsc = if patched {
        "/* ts-patch */"
    } else {
        "/* tsc */"
    };
    project.write(
        &format!("{dir}/node_modules/typescript/package.json"),
        "{\"name\":\"typescript\"}",
    );
    project.write(&format!("{dir}/node_modules/typescript/lib/tsc.js"), tsc);
    let bin = format!("{dir}/node_modules/typescript/bin/tsc");
    project.write(&bin, "#!/bin/sh\nexit 0\n");
    fs::set_permissions(project.root().join(&bin), fs::Permissions::from_mode(0o755))
        .expect("it runs");
    fs::create_dir_all(project.root().join(format!("{dir}/node_modules/.bin"))).expect(".bin");
    let link = project.root().join(format!("{dir}/node_modules/.bin/tsc"));
    std::os::unix::fs::symlink("../typescript/bin/tsc", link).expect("the link");
}

#[test]
fn a_relative_path_entry_finds_the_tsc_of_the_units_folder() {
    if guard_off() {
        return;
    }
    let mut project = project();
    let config =
        crate::common::project_text(project.root().join("fastgate.toml")).expect("the config");
    let unit = "\n[target.plain]\nboundary = 'fixture'\nrung = 'typecheck'\nrunner = 'tsc'\nroot = 'web'\n\
                version = '7.0.2'\nproject-file = 'tsconfig.json'\nreads = ['web/**']\n";
    project.write(
        "fastgate.toml",
        &format!("{}{unit}", config.replace("'bun-check'", "'tsc'")),
    );
    project.write("web/tsconfig.json", TRANSFORM);
    typescript_package(&project, ".", true);
    typescript_package(&project, "web", false);
    let path = project
        .env
        .iter()
        .find(|(name, _)| *name == "PATH")
        .expect("a PATH")
        .1
        .clone();
    let mut dirs = vec![std::path::PathBuf::from("node_modules/.bin")];
    dirs.extend(std::env::split_paths(&path));
    project.env.retain(|(name, _)| *name != "PATH");
    project
        .env
        .push(("PATH", std::env::join_paths(dirs).expect("a PATH").into()));
    let (doc, exit) = project.check("plain");
    assert_eq!(
        exit, 3,
        "the patched tsc at the root is not the one web runs: {doc:#}"
    );
    assert!(doc.to_string().contains("transform plugin"), "{doc:#}");
}

#[test]
fn the_report_and_why_name_the_bun_and_where_it_came_from() {
    if guard_off() {
        return;
    }
    let project = project();
    let (doc, exit) = project.check("ts");
    assert_eq!(exit, 0, "{doc:#}");
    let checker = doc["checkers"]["ts"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(
        checker.contains("bun check 1.5.0") && checker.contains("PATH"),
        "{doc:#}"
    );
    let out = project.run(&["why", "ts"]);
    let text = crate::common::stdout(&out);
    assert!(
        text.contains("bun check 1.5.0") && text.contains("PATH"),
        "{text}{}{:?}",
        crate::common::stderr(&out),
        out.status.code()
    );
    let out = project.run(&["why", "ts", "--json"]);
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a JSON document");
    crate::common::conforms(&project.sample, &["why"], &doc);
    assert!(
        doc["checker"]
            .as_str()
            .unwrap_or_default()
            .contains("bun check 1.5.0"),
        "{doc:#}"
    );
    assert!(
        doc.get("run_id").is_some() && doc.get("explanation").is_some(),
        "{doc:#}"
    );
    project.write("web/.bun-version", "1.5.0\n");
    let (doc, _) = project.check("ts");
    let checker = doc["checkers"]["ts"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(checker.contains(".bun-version"), "{doc:#}");
}
