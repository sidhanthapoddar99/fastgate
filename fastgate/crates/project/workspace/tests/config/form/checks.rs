//! Lint, format and type check: who shares a run, and what it looks at.

use super::Project;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::config::keys::gate::GateRung;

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

/// One call of a tool runs once, whatever its names are, and each name leads to it.
#[test]
fn checks_that_make_the_same_call_are_one() {
    let api = |lint: &str| {
        format!(
            "language: rust\npaths: [api/**]\ntest: false\nformat: false\nlint:\n  also: {{ {lint} }}\n\
             typecheck:\n  also: {{ types: {{ flags: [--no-default-features] }} }}\n"
        )
    };
    let project = |lint: &str| workspace(&[(".fastgate/boundaries/api.yaml", &api(lint))]).loaded();
    let bare = "{ flags: [--no-default-features] }";
    for (what, lint, own) in [
        (
            "two names",
            format!("a: {bare}, b: {bare}"),
            &["api.lint", "api.lint-a"][..],
        ),
        (
            "the plain one",
            format!("a: {bare}, b: {{}}"),
            &["api.lint", "api.lint-a"],
        ),
        (
            "one for another system",
            format!("a: {bare}, b: {{ platform: wasm32-wasip1 }}"),
            &["api.lint", "api.lint-a", "api.lint-b"],
        ),
    ] {
        let loaded = project(&lint);
        assert_eq!(super::names(&loaded), own, "{what}");
        let types = loaded.checks_for("typecheck", Some("api"));
        assert_eq!(Vec::from_iter(types), ["api.lint", "api.lint-a"], "{what}");
        assert_eq!(
            args(&loaded, "api.lint-a"),
            ["--no-default-features", "--package=api"]
        );
    }
}

/// Clippy looks at all targets where nobody says it, so a type check that says it asks for the same
/// as the lint.
#[test]
fn a_switch_that_says_the_usual_value_changes_no_call() {
    for (all, own) in [
        ("true", &["api.lint"][..]),
        ("false", &["api.lint", "api.typecheck"]),
    ] {
        let api = format!(
            "language: rust\npaths: [api/**]\ntest: false\nformat: false\n\
             typecheck: {{ all-targets: {all} }}\n"
        );
        let loaded = workspace(&[(".fastgate/boundaries/api.yaml", &api)]).loaded();
        assert_eq!(super::names(&loaded), own, "{all}");
    }
}

/// Clippy's lint does the work of the type check here, and the gate still asks no type check for
/// what the boundary leaves out of it.
#[test]
fn a_file_left_out_of_the_type_check_stays_left_out_when_the_lint_does_its_work() {
    let api = "language: rust\npaths: [api/**]\ntypecheck: { except: [api/old/**] }\n";
    let loaded = workspace(&[(".fastgate/boundaries/api.yaml", api)]).loaded();
    assert!(!loaded.config.checks.contains_key("api.typecheck"));
    let waived = |rung| {
        loaded
            .config
            .gate_without_paths
            .waives(rung, "api/old/a.rs")
    };
    assert!(waived(GateRung::Typecheck).is_some() && waived(GateRung::Lint).is_none());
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

#[test]
fn a_lint_whose_files_are_all_left_out_by_except_is_no_check() {
    let loaded = Project::new(&[
        (
            ".fastgate/languages/typescript.yaml",
            "format: false\ntypecheck: false\nlint:\n  except: [scripts/**]\n",
        ),
        (
            ".fastgate/boundaries/ctl.yaml",
            "paths: [scripts/**]\nlanguage: typescript\ntest: false\n",
        ),
        (
            ".fastgate/boundaries/web.yaml",
            "paths: [web/**]\nlanguage: typescript\ntest: false\n",
        ),
        ("scripts/a.ts", "export const a = 1;\n"),
        ("web/b.ts", "export const b = 1;\n"),
        (
            "web/package.json",
            r#"{"name":"web","devDependencies":{"oxlint":"1.0.0"}}"#,
        ),
    ])
    .loaded();
    assert!(!loaded.config.checks.contains_key("ctl.lint"));
    assert!(loaded.checks_for("lint", Some("ctl")).is_empty());
    assert!(loaded.absent().iter().all(|a| a.boundary != "ctl"));
    assert!(loaded.config.checks.contains_key("web.lint"));
    assert!(
        loaded
            .config
            .gate_without_paths
            .waives(GateRung::Lint, "scripts/a.ts")
            .is_some()
    );
}

#[test]
fn a_format_check_whose_files_are_all_left_out_by_except_is_no_check() {
    let loaded = Project::new(&[
        (
            ".fastgate/languages/typescript.yaml",
            "lint: false\ntypecheck: false\nformat:\n  except: [scripts/**]\n",
        ),
        (
            ".fastgate/boundaries/ctl.yaml",
            "paths: [scripts/**]\nlanguage: typescript\ntest: false\n",
        ),
        ("scripts/a.ts", "export const a = 1;\n"),
    ])
    .loaded();
    assert!(!loaded.config.checks.contains_key("ctl.format"));
    assert!(loaded.checks_for("format", Some("ctl")).is_empty());
    assert!(loaded.absent().iter().all(|a| a.boundary != "ctl"));
}

#[test]
fn rustfmt_without_exceptions_keeps_the_whole_workspace() {
    let loaded = workspace(&[CORE, ("outside.rs", "")]).loaded();
    let unit = &loaded.config.checks["core.format"].unit;
    assert!(unit.paths.is_empty(), "{:?}", unit.paths);
    assert!(unit.args.is_empty(), "{:?}", unit.args);
}

#[test]
fn rustfmt_takes_only_the_exception_from_the_whole_root() {
    let core = format!("{}format: {{ except: [core/src/skip.rs] }}\n", CORE.1);
    let loaded = workspace(&[(CORE.0, &core), ("core/src/skip.rs", "")]).loaded();
    let unit = &loaded.config.checks["core.format"].unit;
    assert_eq!(unit.paths, [".", "!core/src/skip.rs"]);
}

#[test]
fn rustfmt_joins_boundaries_before_applying_their_exceptions() {
    let core = format!("{}format: {{ except: [core/src/made/**] }}\n", CORE.1);
    let loaded = workspace(&[API, (CORE.0, &core), ("core/src/made/skip.rs", "")]).loaded();
    for boundary in ["api", "core"] {
        let checks = loaded.checks_for("format", Some(boundary));
        assert_eq!(Vec::from_iter(checks), ["format.rust"]);
    }
    let unit = &loaded.config.checks["format.rust"].unit;
    assert_eq!(unit.paths, [".", "!core/src/made"]);
}

#[test]
fn rustfmt_has_no_unit_when_every_source_is_excepted() {
    let api = "language: rust\npaths: [api/**]\ntest: false\nlint: false\ntypecheck: false\n\
               format: { except: [api/**] }\n";
    let rust = workspace(&[(".fastgate/boundaries/api.yaml", api)]).loaded();
    assert!(!rust.config.checks.contains_key("api.format"));
    assert!(rust.checks_for("format", Some("api")).is_empty());
    assert!(rust.absent().iter().all(|a| a.boundary != "api"));
}

#[test]
fn a_typecheck_whose_files_are_all_left_out_by_except_is_no_check() {
    let loaded = Project::new(&[
        (
            ".fastgate/languages/python.yaml",
            "lint: false\ntypecheck:\n  except: [scripts/**]\n",
        ),
        (
            ".fastgate/boundaries/ctl.yaml",
            "paths: [scripts/**]\nlanguage: python\ntest: false\n",
        ),
        (
            ".fastgate/boundaries/app.yaml",
            "paths: [app/**]\nlanguage: python\ntest: false\n",
        ),
        ("scripts/a.py", "a: int = 1\n"),
        ("app/b.py", "b: int = 2\n"),
        ("app/pyproject.toml", "[tool.mypy]\n"),
    ])
    .loaded();
    assert!(!loaded.config.checks.contains_key("ctl.typecheck"));
    assert!(loaded.checks_for("typecheck", Some("ctl")).is_empty());
    assert!(loaded.absent().iter().all(|a| a.boundary != "ctl"));
    assert!(loaded.config.checks.contains_key("app.typecheck"));
    assert!(
        loaded
            .config
            .gate_without_paths
            .waives(GateRung::Typecheck, "scripts/a.py")
            .is_some()
    );
}

#[test]
fn a_typescript_typecheck_whose_files_are_all_left_out_by_except_is_no_check() {
    let loaded = Project::new(&[
        (
            ".fastgate/languages/typescript.yaml",
            "lint: false\nformat: false\ntypecheck:\n  except: ['scripts/*.ts']\n",
        ),
        (
            ".fastgate/boundaries/ctl.yaml",
            "paths: [scripts/**]\nlanguage: typescript\ntest: false\n",
        ),
        (
            ".fastgate/boundaries/web.yaml",
            "paths: [web/**]\nlanguage: typescript\ntest: false\n",
        ),
        ("scripts/a.ts", "export const a: number = 1;\n"),
        ("scripts/README.md", "# scripts\n"),
        ("scripts/tsconfig.json", "{}\n"),
        (
            "scripts/package.json",
            r#"{"name":"scripts","devDependencies":{"typescript":"5.0.0"}}"#,
        ),
        ("web/b.ts", "export const b: number = 2;\n"),
        ("web/tsconfig.json", "{}\n"),
        (
            "web/package.json",
            r#"{"name":"web","devDependencies":{"typescript":"5.0.0"}}"#,
        ),
    ])
    .loaded();
    assert!(!loaded.config.checks.contains_key("ctl.typecheck"));
    assert!(loaded.checks_for("typecheck", Some("ctl")).is_empty());
    assert!(loaded.absent().iter().all(|a| a.boundary != "ctl"));
    assert!(loaded.config.checks.contains_key("web.typecheck"));
    assert!(
        loaded
            .config
            .gate_without_paths
            .waives(GateRung::Typecheck, "scripts/a.ts")
            .is_some()
    );
}

#[test]
fn a_boundary_with_one_file_left_after_except_still_gets_its_check() {
    let ts = Project::new(&[
        (
            ".fastgate/languages/typescript.yaml",
            "typecheck: false\nlint:\n  except: [scripts/skip.ts]\nformat:\n  except: [scripts/skip.ts]\n",
        ),
        (
            ".fastgate/boundaries/ctl.yaml",
            "paths: [scripts/**]\nlanguage: typescript\ntest: false\n",
        ),
        ("scripts/skip.ts", "export const a = 1;\n"),
        ("scripts/keep.ts", "export const b = 2;\n"),
    ])
    .loaded();
    assert!(ts.config.checks.contains_key("ctl.lint"));
    assert!(ts.config.checks.contains_key("ctl.format"));
    assert_eq!(
        ts.config.checks["ctl.lint"].unit.paths,
        ["scripts", "!scripts/skip.ts"]
    );
    assert_eq!(
        ts.config.checks["ctl.format"].unit.paths,
        ["scripts", "!scripts/skip.ts"]
    );

    let py = Project::new(&[
        (
            ".fastgate/languages/python.yaml",
            "lint: false\ntypecheck:\n  except: [scripts/skip.py]\n",
        ),
        (
            ".fastgate/boundaries/ctl.yaml",
            "paths: [scripts/**]\nlanguage: python\ntest: false\n",
        ),
        ("scripts/skip.py", "a: int = 1\n"),
        ("scripts/keep.py", "b: int = 2\n"),
    ])
    .loaded();
    assert!(py.config.checks.contains_key("ctl.typecheck"));
    assert_eq!(
        py.config.checks["ctl.typecheck"].unit.paths,
        ["scripts", "!scripts/skip.py"]
    );

    // A `tsc` boundary with one source file left after `except` still gets its type check.
    let tsc = Project::new(&[
        (
            ".fastgate/languages/typescript.yaml",
            "lint: false\nformat: false\ntypecheck:\n  except: [web/skip.ts]\n",
        ),
        (
            ".fastgate/boundaries/web.yaml",
            "paths: [web/**]\nlanguage: typescript\ntest: false\n",
        ),
        ("web/tsconfig.json", "{}\n"),
        ("web/skip.ts", "export const a = 1;\n"),
        ("web/keep.ts", "export const b = 2;\n"),
    ])
    .loaded();
    assert!(tsc.config.checks.contains_key("web.typecheck"));

    let clippy = workspace(&[
        ("api/src/skip.rs", ""),
        (
            ".fastgate/boundaries/api.yaml",
            "language: rust\npaths: [api/**]\ntest: false\nformat: false\n\
             lint: { except: [api/src/skip.rs] }\n",
        ),
    ])
    .loaded();
    assert!(clippy.config.checks.contains_key("api.lint"));
}

#[test]
fn a_data_file_in_another_crate_selects_the_boundary_without_pulling_that_crate_into_clippy() {
    use fastgate_workspace::select::{Changes, Rung, for_rung, select};

    let loaded = workspace(&[
        ("core/data/schema.json", "{}\n"),
        (
            ".fastgate/boundaries/api.yaml",
            "language: rust\npaths: [api/**, core/data/schema.json, core/assets/*.json]\ntest: false\n",
        ),
    ])
    .loaded();
    assert_eq!(
        loaded.config.checks["api.lint"].unit.args,
        ["--package=api"]
    );
    let changes = Changes {
        paths: vec!["core/data/schema.json".into()],
        ..Changes::default()
    };
    let plan = for_rung(
        &loaded.compiled,
        select(&loaded.compiled, &changes).expect("select"),
        Rung::Lint,
    )
    .expect("rung");
    let names: Vec<_> = plan.run_names().collect();
    assert_eq!(names, ["api.lint"]);
}

#[test]
fn except_on_a_whole_cargo_package_takes_it_out_of_clippy_and_typecheck() {
    let both = workspace(&[(
        ".fastgate/boundaries/api.yaml",
        "language: rust\npaths: [api/**, core/**]\ntest: false\nformat: false\n\
         lint: { except: [core/**] }\ntypecheck: { except: [core/**] }\n",
    )])
    .loaded();
    assert_eq!(args(&both, "api.lint"), ["--package=api"]);
    assert!(!both.config.checks.contains_key("api.typecheck"));
    assert_eq!(
        Vec::from_iter(both.checks_for("typecheck", Some("api"))),
        ["api.lint"]
    );

    let lint_only = workspace(&[(
        ".fastgate/boundaries/api.yaml",
        "language: rust\npaths: [api/**, core/**]\ntest: false\nformat: false\n\
         lint: { except: [core/**] }\n",
    )])
    .loaded();
    assert_eq!(args(&lint_only, "api.lint"), ["--package=api"]);
    assert_eq!(
        args(&lint_only, "api.typecheck"),
        ["--package=api", "--package=core"]
    );

    let all_out = workspace(&[(
        ".fastgate/boundaries/api.yaml",
        "language: rust\npaths: [api/**]\ntest: false\nformat: false\n\
         lint: { except: [api/**] }\ntypecheck: { except: [api/**] }\n",
    )])
    .loaded();
    assert!(!all_out.config.checks.contains_key("api.lint"));
    assert!(!all_out.config.checks.contains_key("api.typecheck"));
    assert!(all_out.absent().is_empty());

    let partial = workspace(&[
        ("api/src/skip.rs", ""),
        (
            ".fastgate/boundaries/api.yaml",
            "language: rust\npaths: [api/**]\ntest: false\nformat: false\n\
             lint: { except: [api/src/skip.rs] }\n",
        ),
    ])
    .loaded();
    assert_eq!(args(&partial, "api.lint"), ["--package=api"]);
}

#[test]
fn alone_keeps_a_check_in_a_tool_call_of_its_own() {
    let both = workspace(&[
        (
            ".fastgate/boundaries/api.yaml",
            "language: rust\npaths: [api/**]\ntest: false\n\
             lint: { alone: true }\nformat: { alone: true }\ntypecheck: { alone: true }\n",
        ),
        (
            ".fastgate/boundaries/core.yaml",
            "language: rust\npaths: [core/**]\ntest: false\n",
        ),
    ])
    .loaded();
    assert_eq!(args(&both, "api.lint"), ["--package=api"]);
    assert_eq!(args(&both, "core.lint"), ["--package=core"]);
    assert!(!both.config.checks.contains_key("api.typecheck"));
    assert_eq!(
        Vec::from_iter(both.checks_for("typecheck", Some("api"))),
        ["api.lint"]
    );
    assert!(both.config.checks.contains_key("api.format"));
    assert!(both.config.checks.contains_key("core.format"));

    // typecheck: { alone: true } is not absorbed by a shared lint call covering other crates
    let tc_only = workspace(&[
        (
            ".fastgate/boundaries/api.yaml",
            "language: rust\npaths: [api/**]\ntest: false\nformat: false\n\
             typecheck: { alone: true }\n",
        ),
        (
            ".fastgate/boundaries/core.yaml",
            "language: rust\npaths: [core/**]\ntest: false\nformat: false\n",
        ),
    ])
    .loaded();
    assert_eq!(
        args(&tc_only, "lint.rust"),
        ["--package=api", "--package=core"]
    );
    assert_eq!(args(&tc_only, "api.typecheck"), ["--package=api"]);

    // also entry with alone: true stays separate from another boundary's matching also entry
    let also = workspace(&[
        (
            ".fastgate/boundaries/api.yaml",
            "language: rust\npaths: [api/**]\ntest: false\nformat: false\n\
             lint:\n  also:\n    extra: { features: [f], alone: true }\n",
        ),
        (
            ".fastgate/boundaries/core.yaml",
            "language: rust\npaths: [core/**]\ntest: false\nformat: false\n\
             lint:\n  also:\n    extra: { features: [f] }\n",
        ),
    ])
    .loaded();
    assert_eq!(
        args(&also, "api.lint-extra"),
        ["--features=f", "--package=api"]
    );
    assert_eq!(
        args(&also, "core.lint-extra"),
        ["--features=f", "--package=core"]
    );
}
