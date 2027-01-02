//! A type check with tsc runs as `bun check` when Bun 1.5 or later is found for the project, and stays on
//! tsc with a line that says why when it is not, or when the setup is one Bun cannot prove.

use super::bun::{BUN, UNIT, WEB, configure};
use super::{Project, TSC};
use crate::common::{guard_off, kinds::kind, write_script};
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;

/// A project that keeps tsc.
const KEEPS_TSC: &str = "tools: { typecheck: { name: tsc, version: 7.0.2, run: [sh, ./tsc] } }\n";

/// The project with a fake Bun first on `PATH`, and no word on its type checker, which is the
/// TypeScript in the packages of `web/`. The fake prints `.git/bin/version` as its version, 1.5.0
/// when that is absent.
fn project() -> Project {
    let mut project = Project::new();
    configure(&project, "");
    install(&project, "web");
    crate::common::commit(project.root(), "the default checker");
    // Only a change gives a unit work.
    project.write("web/a.ts", "export const a = 2\n");
    let bin = project.root().join(".git/bin");
    let version = "if [ \"$1\" = --version ]; then echo asked >> \"$(dirname \"$0\")/../bun.versions\"; \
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

/// TypeScript as a package of the project in `folder`, with the fake tsc as its program.
fn install(project: &Project, folder: &str) {
    let manifest = "{ \"devDependencies\": { \"typescript\": \"7.0.2\" } }\n";
    project.write(&format!("{folder}/package.json"), manifest);
    let packages = project.root().join(folder).join("node_modules");
    let package = "{ \"name\": \"typescript\", \"version\": \"7.0.2\" }\n";
    project.write(
        &format!("{folder}/node_modules/typescript/package.json"),
        package,
    );
    fs::create_dir_all(packages.join(".bin")).expect("the programs");
    write_script(&packages.join(".bin/tsc"), &format!("#!/bin/sh\n{TSC}"));
}

fn bun_calls(project: &Project) -> usize {
    let calls = fs::read_to_string(project.root().join(".git/bun.calls")).unwrap_or_default();
    calls.lines().count()
}

/// The lines of the FG9018 notes the command gave.
fn notes(doc: &Value) -> String {
    let text = doc.to_string();
    assert_eq!(
        text.contains("FG9018"),
        text.contains("`web.typecheck`"),
        "{doc:#}"
    );
    text
}

#[test]
fn the_project_can_keep_tsc() {
    if guard_off() {
        return;
    }
    let project = project();
    configure(&project, KEEPS_TSC);
    let (doc, exit) = project.check(UNIT);
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(bun_calls(&project), 0, "{doc:#}");
    assert!(!notes(&doc).contains("FG9018"), "{doc:#}");
    // The report still names the tsc it runs, as configured, since nothing verified it.
    let types = kind(&doc, "types");
    let checker = types["checkers"][UNIT].as_str().unwrap_or_default();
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
    let (doc, exit) = project.check(UNIT);
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(bun_calls(&project), 0, "{doc:#}");
    let notes = notes(&doc);
    assert!(
        notes.contains(".git/.cswap") && notes.contains("holds `bun`"),
        "{doc:#}"
    );
}

#[test]
fn a_check_stays_on_tsc_and_says_why() {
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
        let (doc, exit) = project.check(UNIT);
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
    let (doc, exit) = project.check(UNIT);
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
    let (doc, exit) = project.check(UNIT);
    assert_eq!(exit, 3, "{doc:#}");
    assert_eq!(bun_calls(&project), 0, "{doc:#}");
    assert!(doc.to_string().contains("transform plugin"), "{doc:#}");
}

#[test]
fn a_gate_checks_with_bun_and_no_state() {
    if guard_off() {
        return;
    }
    let project = project();
    let out = project.run(&["run", "--delta", "HEAD"]);
    let text = crate::common::stdout(&out);
    assert_eq!(out.status.code(), Some(0), "{text}");
    let calls = fs::read_to_string(project.root().join(".git/bun.calls")).unwrap_or_default();
    assert_eq!(calls, "cold\n", "{text}");
}

/// Adds the boundary `name` over the TypeScript project in the folder `name`, with `tsconfig` as its
/// config.
fn add_boundary(project: &Project, name: &str, tsconfig: &str) {
    let boundary =
        format!("language: typescript\npaths: [{name}/**]\nformat: false\ntest: false\n");
    project.write(&format!(".fastgate/boundaries/{name}.yaml"), &boundary);
    install(project, name);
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
    add_boundary(&project, "other", TRANSFORM);
    let (doc, exit) = project.check(UNIT);
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(bun_calls(&project), 1, "{doc:#}");
    let (doc, exit) = project.check("other.typecheck");
    assert_eq!(exit, 3, "the unit itself still stops: {doc:#}");
}

/// How often Bun was asked its version while `fastgate run` checked the project, with a second
/// check over the same folder or not.
fn versions_asked(twin: bool) -> usize {
    let project = project();
    if twin {
        let both = "typecheck: { project: [web/tsconfig.json, web/tsconfig.node.json] }\n";
        project.write(".fastgate/boundaries/web.yaml", &format!("{WEB}{both}"));
        let config = fs::read(project.root().join("web/tsconfig.json")).unwrap();
        fs::write(project.root().join("web/tsconfig.node.json"), config).unwrap();
    }
    let out = project.run(&["run", "--only", "types", "--delta", "HEAD", "--json"]);
    let (doc, exit) = crate::common::document(&out);
    assert_eq!(exit, 0, "{doc:#}");
    let units = doc["targets"].as_array().expect("units").len();
    assert_eq!(units, 1 + usize::from(twin), "{doc:#}");
    assert_eq!(bun_calls(&project), units, "{doc:#}");
    let asked = fs::read_to_string(project.root().join(".git/bun.versions")).unwrap_or_default();
    asked.lines().count()
}

#[test]
fn bun_is_asked_its_version_once_for_the_checks_of_a_folder() {
    if guard_off() {
        return;
    }
    assert_eq!(versions_asked(true), versions_asked(false));
}

#[test]
fn keeping_tsc_still_stops_on_a_transform_plugin_its_tsc_cannot_run() {
    if guard_off() {
        return;
    }
    let project = project();
    configure(&project, KEEPS_TSC);
    project.write("web/tsconfig.json", TRANSFORM);
    let (doc, exit) = project.check(UNIT);
    assert_eq!(exit, 3, "{doc:#}");
    assert!(doc.to_string().contains("transform plugin"), "{doc:#}");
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
fn a_relative_path_entry_finds_the_tsc_of_the_checks_folder() {
    if guard_off() {
        return;
    }
    let mut project = project();
    // Without a path before it, the tool's own name is looked up on `PATH`.
    let by_name = "tools: { typecheck: { name: tsc, version: 7.0.2, run: [tsc] } }\n";
    configure(&project, by_name);
    let _ = fs::remove_dir_all(project.root().join("web/node_modules"));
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
    let (doc, exit) = project.check(UNIT);
    assert_eq!(
        exit, 3,
        "the patched tsc at the root is not the one web runs: {doc:#}"
    );
    assert!(doc.to_string().contains("transform plugin"), "{doc:#}");
}

/// A type check with tsc runs as `bun check` when Bun 1.5 is found, without a note.
#[test]
fn the_report_and_why_name_the_bun_and_where_it_came_from() {
    if guard_off() {
        return;
    }
    let project = project();
    let (doc, exit) = project.check(UNIT);
    assert_eq!(exit, 0, "{doc:#}");
    assert_eq!(bun_calls(&project), 1, "{doc:#}");
    let noted = notes(&doc).contains("FG9018");
    assert!(!noted, "no note for a plain setup: {doc:#}");
    assert!(doc.to_string().contains("bun-check"), "{doc:#}");
    let checker = kind(&doc, "types")["checkers"][UNIT]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(
        checker.contains("bun check 1.5.0") && checker.contains("PATH"),
        "{doc:#}"
    );
    let out = project.run(&["why", UNIT]);
    let text = crate::common::stdout(&out);
    assert!(
        text.contains("bun check 1.5.0") && text.contains("PATH"),
        "{text}{}{:?}",
        crate::common::stderr(&out),
        out.status.code()
    );
    let out = project.run(&["why", UNIT, "--json"]);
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
    let (doc, _) = project.check(UNIT);
    let checker = kind(&doc, "types")["checkers"][UNIT]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    assert!(checker.contains(".bun-version"), "{doc:#}");
}
