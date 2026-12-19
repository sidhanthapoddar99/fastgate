//! Every starter config the fastgate skill ships loads through the real config loader and passes
//! `fastgate check` with no error and no warning on a tree of the shape it describes. Every file of
//! a template is copied into its tree, so the files in its `.fastgate/` folder are checked too. A
//! template that drifts from the program, or a new template without a tree here, fails this test.
//! The Go template's check asks `go list`, so Go must be on `PATH`, as for the Go runner's tests.

mod trees;

use crate::common::{Sample, code, fixture, git, write};
use fastgate_workspace::config::keys::gate::GateRung;
use fastgate_workspace::config::keys::target::Runner;
use fastgate_workspace::config::{Find, LoadOptions, Loaded, PROJECT_FILE, load};
use fastgate_workspace::select::Rung;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use trees::TREES;

#[test]
fn every_template_has_a_tree_and_every_tree_a_template() {
    let mut shipped: Vec<String> = fs::read_dir(templates())
        .expect("the skill's templates folder")
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    shipped.sort_unstable();
    let known: Vec<&str> = TREES.iter().map(|(name, _)| *name).collect();
    assert_eq!(shipped, known);
}

#[test]
fn every_template_loads_and_checks_clean_on_its_tree() {
    for (name, files) in TREES {
        let shipped = template_files(&templates().join(name));
        let sample = Sample::new();
        let root = sample.dir.path();
        for (path, text) in &shipped {
            write(root, path, text);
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

        let loaded = load(&LoadOptions::files_only(Find::File(
            root.join(PROJECT_FILE),
        )))
        .unwrap_or_else(|e| panic!("{name}: the loader refused the template: {e:?}"));
        assert!(
            !loaded.project.target.is_empty(),
            "{name}: the template names no target"
        );
        for target in declared_targets(&shipped) {
            assert!(
                loaded.project.target.contains_key(&target),
                "{name}: the target `{target}` of a template file did not load"
            );
        }
        gate_rungs_can_pass(name, &loaded);

        let tools = tool_env();
        let tools: Vec<(&str, &str)> = tools.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let (doc, out) = sample.json_env(&["check"], &tools);
        assert_eq!(code(&out), 0, "{name}: {doc:#}");
        for diagnostic in doc["diagnostics"].as_array().expect("check diagnostics") {
            // Every sample intentionally commits README.md. Other warnings still mean
            // the template disagrees with its tree.
            assert_eq!(diagnostic["code"], "FG2049", "{name}: {diagnostic}");
            let cause = diagnostic["cause"].as_str().expect("tracked paths");
            let examples: Vec<_> = cause.split('`').skip(1).step_by(2).collect();
            assert!(
                !examples.is_empty() && examples.iter().all(|path| path.ends_with(".md")),
                "{name}: {diagnostic}"
            );
        }
    }
}

/// A project set up from the template `name` can pass its gate: each lint and typecheck rung has a
/// unit or is left out on purpose, and each language checked on one rung is checked on the other.
fn gate_rungs_can_pass(name: &str, loaded: &Loaded) {
    let left_out = |gate: GateRung| {
        let mut without = loaded.project.gate.without.iter();
        without.any(|entry| entry.value == gate)
    };
    // `fastgate gate` cannot pass while a rung has no unit that `[gate] without` leaves
    // unnamed, so a project set up from a template could never pass its gate.
    for rung in [GateRung::Lint, GateRung::Typecheck] {
        let has_unit = loaded
            .project
            .target
            .values()
            .any(|target| rung.units().contains(&target.value.rung));
        assert!(
            has_unit || left_out(rung),
            "{name}: no {} unit, and `[gate] without` does not name the rung",
            rung.name()
        );
    }
    // The gate needs a passing native unit on each rung it runs for every changed .rs, .py or
    // .ts file, or that rung could not run (FG9016). So a language a template checks on one
    // rung, it checks on the other, unless `[gate] without` leaves the other out.
    let checked = |rung: Rung| -> BTreeSet<&str> {
        let targets = loaded.project.target.values();
        targets
            .filter(|target| target.value.rung == rung)
            .filter_map(|target| language(target.value.runner))
            .collect()
    };
    for (gate, rung, other) in [
        (GateRung::Typecheck, Rung::Lint, Rung::Typecheck),
        (GateRung::Lint, Rung::Typecheck, Rung::Lint),
    ] {
        if left_out(gate) {
            continue;
        }
        let missing: Vec<_> = checked(rung).difference(&checked(other)).copied().collect();
        assert!(
            missing.is_empty(),
            "{name}: the {} rung checks no {missing:?} source, so a change to one could not \
             pass the gate",
            gate.name()
        );
    }
}

/// The language whose changed files a native unit of `runner` covers in the gate.
fn language(runner: Runner) -> Option<&'static str> {
    match runner {
        Runner::Clippy => Some("Rust"),
        Runner::Ruff | Runner::Mypy | Runner::Ty => Some("Python"),
        Runner::Oxlint | Runner::Tsc => Some("TypeScript"),
        _ => None,
    }
}

/// The account's own Cargo and rustup homes, and this build's toolchain, so the check can ask Cargo
/// for the packages that `data-readers` names. The fixture's own home has no toolchain.
fn tool_env() -> Vec<(&'static str, String)> {
    let homes = fixture::tool_homes().into_iter();
    let mut env: Vec<_> = homes
        .map(|(key, home)| (key, home.into_string().expect("a UTF-8 tool home")))
        .collect();
    if let Ok(toolchain) = std::env::var("RUSTUP_TOOLCHAIN") {
        env.push(("RUSTUP_TOOLCHAIN", toolchain));
    }
    env
}

fn templates() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../plugins/fastgate/skills/fastgate/templates")
}

/// Every file below `dir`, as its path from `dir` with `/` between folders, and its text. The
/// template's own `fastgate.toml` must be one of them.
fn template_files(dir: &Path) -> Vec<(String, String)> {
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
    assert!(
        found.iter().any(|(path, _)| path == PROJECT_FILE),
        "{dir:?} holds no {PROJECT_FILE}"
    );
    found
}

/// The name of every `[target.<name>]` that a TOML file of the template defines.
fn declared_targets(files: &[(String, String)]) -> Vec<String> {
    let toml_files = files.iter().filter(|(path, _)| path.ends_with(".toml"));
    let tables = toml_files.map(|(path, text)| {
        text.parse::<toml::Table>()
            .unwrap_or_else(|e| panic!("{path}: {e}"))
    });
    let targets = tables.filter_map(|table| table.get("target")?.as_table().cloned());
    targets
        .flat_map(|table| table.into_iter().map(|(name, _)| name))
        .collect()
}
