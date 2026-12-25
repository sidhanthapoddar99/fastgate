//! Lint, format and type check: who shares a run, and what it looks at.

use super::Project;
use fastgate_workspace::config::Loaded;

const CRATE: &str = "[package]\nname = \"NAME\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";

/// A workspace of three packages, each a boundary but the last.
fn workspace(files: &[(&str, &str)]) -> Project {
    let crates = ["api", "core", "tools"].map(|name| (name, CRATE.replace("NAME", name)));
    let manifests = crates.map(|(name, text)| (format!("{name}/Cargo.toml"), text));
    let mut all = vec![(
        "Cargo.toml",
        "[workspace]\nmembers = [\"api\", \"core\", \"tools\"]\n",
    )];
    all.extend(
        manifests
            .iter()
            .map(|(path, text)| (path.as_str(), text.as_str())),
    );
    for path in ["api/src/lib.rs", "core/src/lib.rs", "tools/src/lib.rs"] {
        all.push((path, ""));
    }
    all.extend_from_slice(files);
    Project::new(&all)
}

const API: (&str, &str) = (
    ".fastgate/boundaries/api.yaml",
    "language: rust\npaths: [api/**]\nuses: [core]\n",
);
const CORE: (&str, &str) = (
    ".fastgate/boundaries/core.yaml",
    "language: rust\npaths: [core/**]\n",
);

fn args(loaded: &Loaded, name: &str) -> Vec<String> {
    loaded.config.checks[name].unit.args.clone()
}

#[test]
fn boundaries_of_one_workspace_share_a_lint_of_their_packages() {
    let loaded = workspace(&[API, CORE]).loaded();
    let named = ["--package=api", "--package=core"];
    assert_eq!(args(&loaded, "lint.rust"), named);
    // Clippy's lint checks the types too, so it stands for the type check of both.
    for (kind, name) in [
        ("lint", "lint.rust"),
        ("format", "format.rust"),
        ("typecheck", "lint.rust"),
    ] {
        for boundary in ["api", "core"] {
            assert_eq!(
                Vec::from_iter(loaded.checks_for(kind, Some(boundary))),
                [name],
                "{kind}"
            );
        }
    }
}

/// Clippy's lint builds the code, so it reads what a recipe makes for the type check.
#[test]
fn a_lint_that_checks_the_types_waits_for_the_recipes_of_the_type_check() {
    let recipe = |name| (name, "run: [sh, make.sh]\nwrites: [api/src/made.rs]\n");
    let api = (
        ".fastgate/boundaries/api.yaml",
        "language: rust\npaths: [api/**]\ntypecheck: { recipes: [made] }\n",
    );
    let loaded = workspace(&[api, CORE, recipe(".fastgate/recipes/made.yaml")]).loaded();
    assert!(!loaded.config.checks.contains_key("api.typecheck"));
    assert_eq!(loaded.config.recipes.of("lint.rust"), ["made"]);
    assert_eq!(loaded.config.recipes.of("format.rust"), [""; 0]);
}

#[test]
fn an_option_of_a_kind_stays_with_its_first_run_and_one_of_the_language_reaches_all() {
    let rust = (
        ".fastgate/languages/rust.yaml",
        "no-deps: false\ntypecheck: { all-targets: false }\n",
    );
    let also = (
        ".fastgate/boundaries/api.yaml",
        "language: rust\npaths: [api/**]\ntypecheck:\n  also:\n    arm: { flags: [--no-default-features] }\n",
    );
    let loaded = workspace(&[rust, also]).loaded();
    let checks = &loaded.config.checks;
    let found: Vec<_> = checks
        .iter()
        .filter(|(_, check)| check.unit.tool == fastgate_workspace::check::Tool::Clippy)
        .map(|(name, check)| {
            (
                name.as_str(),
                check.unit.clippy.all_targets,
                check.unit.clippy.no_deps,
            )
        })
        .collect();
    let expected = [
        ("api.lint", true, false),
        ("api.typecheck", false, false),
        ("api.typecheck-arm", true, false),
    ];
    assert_eq!(found, expected);
}

/// A person who has only the format check reads there which check the gate still has.
#[test]
fn a_gate_without_a_kind_that_the_project_has_names_the_check() {
    let main = ".fastgate/fastgate.yaml";
    let without = |core: &str, kind: &str| {
        let core = format!("{}{core}", CORE.1);
        let gate = format!("gate:\n  without: [{kind}]\n");
        workspace(&[(CORE.0, &core), (main, &gate)]).faults()
    };
    let says = |fault: &str, words: &str| {
        assert!(fault.contains(".fastgate/fastgate.yaml:2: "), "{fault}");
        assert!(fault.ends_with(words), "{fault}");
    };
    let faults = without("lint: false\nformat: true\n", "lint");
    assert_eq!(faults.len(), 1, "{faults:?}");
    says(
        &faults[0],
        "`gate.without` says that the project has no `lint`, but it has the check `core.format`, \
         and a format check counts as lint; remove one of the two",
    );
    let faults = without("lint: false\ntypecheck: true\n", "typecheck");
    assert_eq!(faults.len(), 1, "{faults:?}");
    says(&faults[0], "; remove one of the two");
}

/// What the language's file turns off, one boundary turns on again. One without a word has none.
#[test]
fn a_boundary_turns_on_what_its_language_turns_off() {
    let rust = (
        ".fastgate/languages/rust.yaml",
        "lint: false\nformat: false\ntypecheck: false\n",
    );
    let off = "language: rust\npaths: [api/**]\ntest: false\n";
    let on = "language: rust\npaths: [core/**]\ntest: false\nlint: true\n";
    let changed = "language: rust\npaths: [tools/**]\ntest: false\nlint: { flags: [--no-default-features] }\n";
    let loaded = workspace(&[
        rust,
        (".fastgate/boundaries/a.yaml", off),
        (".fastgate/boundaries/b.yaml", on),
        (".fastgate/boundaries/c.yaml", changed),
    ])
    .loaded();
    for (boundary, checks) in [("a", 0), ("b", 1), ("c", 1)] {
        assert_eq!(
            loaded.checks_for("lint", Some(boundary)).len(),
            checks,
            "{boundary}"
        );
        assert!(
            loaded.checks_for("format", Some(boundary)).is_empty(),
            "{boundary}"
        );
    }
}
