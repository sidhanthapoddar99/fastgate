//! Every starter config the fastgate skill ships loads through the real config loader and passes
//! `fastgate check` with no error and no warning on a tree of the shape it describes. Every file of
//! a template is copied into its tree, so the files in its `.fastgate/` folder are checked too. A
//! template that drifts from the program, or a new template without a tree here, fails this test.
//! The single files beside them, such as a service to copy, are part of the trees that use them.
//! The Go template's check asks `go list`, so Go must be on `PATH`, as for the Go runner's tests.

mod trees;

use crate::common::{Sample, code, fixture, git, product_version, write, write_script};
use fastgate_workspace::config::keys::gate::GateRung;
use fastgate_workspace::config::{Find, LoadOptions, Loaded, load};
use std::fs;
use std::path::{Path, PathBuf};
use trees::TREES;

/// The file that every project's config has.
const MAIN: &str = ".fastgate/fastgate.yaml";

/// What stands beside the templates of whole projects: single files to copy, and `complete`, which
/// shows every key once.
const SINGLES: [&str; 5] = [
    "complete",
    "compose.test.yaml",
    "recipes",
    "resources",
    "scripts",
];

#[test]
fn every_template_has_a_tree_and_every_tree_a_template() {
    let mut shipped: Vec<String> = fs::read_dir(templates())
        .expect("the skill's templates folder")
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    shipped.sort_unstable();
    let mut known: Vec<&str> = TREES.iter().map(|(name, _)| *name).chain(SINGLES).collect();
    known.sort_unstable();
    assert_eq!(shipped, known);
}

#[test]
fn every_template_loads_and_checks_clean_on_its_tree() {
    for (name, files) in TREES {
        let shipped = template_files(&templates().join(name));
        let sample = Sample::new();
        let root = sample.dir.path();
        bare(root);
        for (path, text) in &shipped {
            write(root, path, &for_this_program(text));
        }
        for (path, contents) in *files {
            let taken = shipped.iter().any(|(own, _)| own == path);
            assert!(
                !taken,
                "{name}: the tree overwrites the template's own {path}"
            );
            write(root, path, contents);
        }
        git(root, &["add", "-A"]);
        git(root, &["commit", "-q", "-m", name]);

        let loaded = load(&LoadOptions::files_only(Find::File(root.join(MAIN))))
            .unwrap_or_else(|e| panic!("{name}: the loader refused the template: {e:?}"));
        assert!(
            !loaded.project.target.is_empty(),
            "{name}: the template names no target"
        );
        for boundary in with_checks(&shipped) {
            let own = |check: &String| check.split('.').next() == Some(boundary);
            assert!(
                loaded.project.target.keys().any(own),
                "{name}: the boundary `{boundary}` has no check"
            );
        }
        gate_rungs_can_pass(name, &loaded);

        let programs = tempfile::tempdir().unwrap();
        let tools = tool_env(programs.path());
        let tools: Vec<(&str, &str)> = tools.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let (doc, out) = sample.json_env(&["check"], &tools);
        assert_eq!(code(&out), 0, "{name}: {doc:#}");
        // A warning means that the template disagrees with its tree.
        let told = doc["diagnostics"].as_array().expect("check diagnostics");
        assert!(told.is_empty(), "{name}: {told:#?}");
    }
}

/// The text with this program's own version as its `min-version`. A template names the release that
/// it is written for, which is the next one until the release is made.
fn for_this_program(text: &str) -> String {
    let own = |line: &str| match line.starts_with("min-version:") {
        true => format!("min-version: \"{}\"\n", product_version()),
        false => format!("{line}\n"),
    };
    text.lines().map(own).collect()
}

/// Every key that `complete/` shows is one that the loader knows. Its files mix the languages and
/// name things that are not there, so it has other faults on purpose.
#[test]
fn the_complete_files_have_no_unknown_key() {
    let complete = templates().join("complete");
    let sample = Sample::new();
    let root = sample.dir.path();
    bare(root);
    let home = tempfile::tempdir().expect("a home");
    for (path, text) in files_below(&complete) {
        match path.as_str() {
            "home.yaml" => write(home.path(), "fastgate.yaml", &text),
            _ => write(root, &format!(".fastgate/{path}"), &text),
        }
    }
    let mut options = LoadOptions::files_only(Find::File(root.join(MAIN)));
    options.home = Some(home.path().to_owned());
    let faults = load(&options).err().unwrap_or_default();
    let unknown: Vec<_> = faults
        .iter()
        .filter(|fault| ["FG2010", "FG2011", "FG2012"].contains(&fault.code.id))
        .map(|fault| format!("{:?}: {}", fault.location, fault.cause))
        .collect();
    assert!(unknown.is_empty(), "{unknown:#?}");
}

/// Takes the config of the shared sample away, so that the project has only its own.
pub(super) fn bare(root: &Path) {
    fs::remove_file(root.join("fastgate.toml")).expect("the sample's config");
    fs::remove_dir_all(root.join(".fastgate")).expect("the sample's config folder");
}

/// A project set up from the template `name` can pass its gate: each lint and typecheck rung has a
/// unit or is left out on purpose. `fastgate check` warns about a language checked on one rung
/// only, and the template must check clean.
fn gate_rungs_can_pass(name: &str, loaded: &Loaded) {
    let left_out = |gate: GateRung| {
        let mut without = loaded.project.gate.without.iter();
        without.any(|entry| entry.value == gate)
    };
    // `fastgate gate` cannot pass while a rung has no unit that `[gate] without` leaves
    // unnamed, so a project set up from a template could never pass its gate.
    for rung in [GateRung::Lint, GateRung::Typecheck] {
        // A native unit of another rung can answer for this one, as Clippy's lint pass does for
        // the typecheck rung.
        let answered = loaded.project.target.iter().any(|(target, def)| {
            let own = def.value.rung;
            let tool = loaded
                .config
                .checks
                .get(target)
                .map(|check| check.unit.tool);
            rung.units()
                .iter()
                .any(|&asked| own == asked || tool.is_some_and(|tool| tool.answers(own, asked)))
        });
        assert!(
            answered || left_out(rung),
            "{name}: no {} unit, and `[gate] without` does not name the rung",
            rung.name()
        );
    }
}

/// The account's own Cargo and rustup homes, and this build's toolchain, so the check can ask Cargo
/// for the packages that `data-readers` names. The fixture's own home has no toolchain. The folder
/// `programs` gets the one that a template's service needs and this machine can lack.
fn tool_env(programs: &Path) -> Vec<(&'static str, String)> {
    write_script(&programs.join("sqlx"), "#!/bin/sh\n");
    let mut search = vec![programs.to_owned()];
    search.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let search = std::env::join_paths(search).expect("a search path");
    let homes = fixture::tool_homes().into_iter();
    let mut env: Vec<_> = homes
        .map(|(key, home)| (key, home.into_string().expect("a UTF-8 tool home")))
        .collect();
    if let Ok(toolchain) = std::env::var("RUSTUP_TOOLCHAIN") {
        env.push(("RUSTUP_TOOLCHAIN", toolchain));
    }
    env.push(("PATH", search.into_string().expect("a UTF-8 search path")));
    env
}

fn templates() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../plugins/fastgate/skills/fastgate/templates")
}

/// Every file of a template, which must hold its own `fastgate.yaml`.
fn template_files(dir: &Path) -> Vec<(String, String)> {
    let found = files_below(dir);
    assert!(
        found.iter().any(|(path, _)| path == MAIN),
        "{dir:?} holds no {MAIN}"
    );
    found
}

/// Every file below `dir`, as its path from `dir` with `/` between folders, and its text.
fn files_below(dir: &Path) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let entries = fs::read_dir(&folder).unwrap_or_else(|e| panic!("{folder:?}: {e}"));
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            let parts = path.strip_prefix(dir).unwrap().components();
            let parts: Vec<_> = parts
                .map(|part| part.as_os_str().to_str().unwrap())
                .collect();
            let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
            found.push((parts.join("/"), text));
        }
    }
    found.sort_unstable();
    found
}

/// Each boundary of the template that has a language or commands of its own, so that it has checks.
fn with_checks(files: &[(String, String)]) -> impl Iterator<Item = &str> {
    files.iter().filter_map(|(path, text)| {
        let name = path
            .strip_prefix(".fastgate/boundaries/")?
            .strip_suffix(".yaml")?;
        let checked = |line: &str| line.starts_with("language:") || line.starts_with("custom:");
        text.lines().any(checked).then_some(name)
    })
}
