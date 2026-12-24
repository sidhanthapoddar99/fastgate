//! The speed-only keys of TypeScript, Python and Go, the `threads` ceilings of `[lint]`,
//! `[format]` and `[typecheck]`, and the settings these tables refuse.

use crate::config::common::Setup;
use fastgate_diag::codes::config as code;
use fastgate_workspace::config::show::effective;
use fastgate_workspace::config::view::explain_target::explain_target;
use fastgate_workspace::config::{Loaded, RunKind};
use serde_json::json;
use std::num::NonZeroU32;

const UNITS: [(&str, &str, &str); 8] = [
    ("py-lint", "lint", "ruff"),
    ("py-mypy", "typecheck", "mypy"),
    ("py-ty", "typecheck", "ty"),
    ("ts-lint", "lint", "oxlint"),
    ("ts-fmt", "format", "oxfmt"),
    ("ts-check", "typecheck", "tsc"),
    ("rs-fmt", "format", "rustfmt"),
    ("rs-clippy", "lint", "clippy"),
];

/// A project with a target of every runner under `settings`.
fn project(settings: &str) -> Setup {
    let units = UNITS.map(|(name, rung, runner)| {
        format!(
            "[target.{name}]\nboundary='lane'\nrung = \"{rung}\"\nrunner = \"{runner}\"\nversion = \"1.0.0\"\n\
             reads = [\"**/*\"]\n"
        )
    });
    let text = format!(
        "{settings}[boundary.lane]\npaths=['**']\n{}[target.go-tests]\nboundary='lane'\nrunner = \"go\"\n\
         [target.cmd]\nboundary='lane'\nrunner = \"command\"\ncommand = [\"true\"]\n",
        units.concat()
    );
    Setup::new(&[("fastgate.toml", &text)], &[])
}

fn loaded(settings: &str) -> Loaded {
    project(settings).load(&[], &[]).expect("loads")
}

#[test]
fn mypys_cache_is_off_by_default_and_changes_no_other_unit() {
    let key = "python.typecheck.mypy.incremental";
    let [plain, off, on] = [
        String::new(),
        format!("{key} = false\n"),
        format!("{key} = true\n"),
    ]
    .map(|text| loaded(&text));
    let rows = effective(&plain);
    let shown = rows.iter().find(|row| row.key == key).expect(key);
    assert_eq!(shown.value, json!(false));
    for (name, _, runner) in UNITS {
        let [plain, off, on] = [&plain, &off, &on].map(|loaded| &loaded.config.checks[name].unit);
        assert!(plain.same_invocation(off) && !plain.incremental, "{name}");
        assert_eq!(on.incremental, runner == "mypy", "{name}");
        assert_eq!(plain.same_invocation(on), runner != "mypy", "{name}");
    }
    let told = explain_target(&on, "py-mypy", key).expect("explain");
    assert!(told.applies && !told.in_pass_key, "{told:?}");
    assert_eq!(told.value, Some(json!(true)));
    assert_eq!(told.built_in, Some(json!(false)));
    assert!(!explain_target(&on, "py-ty", key).expect("explain").applies);

    // `"project"` could put the cache in the checkout.
    let faults = project(&format!("{key} = \"project\"\n")).load(&[], &[]);
    let faults = faults.expect_err(key);
    assert!(faults.iter().any(|d| d.cause.contains(key)), "{faults:#?}");
}

#[test]
fn a_tool_reads_the_narrowest_threads_ceiling_of_its_category_and_language() {
    let loaded = loaded(
        "[lint]\nthreads = 6\n[format]\nthreads = 5\n[typecheck]\nthreads = 4\n\
         [python]\nthreads = 3\n[python.lint]\nthreads = 2\n[typescript.typecheck]\nthreads = 3\n",
    );
    for (unit, threads) in [
        ("py-lint", 2),
        ("py-ty", 3),
        ("ts-lint", 6),
        ("ts-fmt", 5),
        ("ts-check", 3),
        ("rs-clippy", 6),
        ("py-mypy", 0),
        ("rs-fmt", 5),
    ] {
        let expected = NonZeroU32::new(threads);
        assert_eq!(loaded.config.checks[unit].threads, expected, "{unit}");
    }
    let RunKind::Command { threads, .. } = &loaded.config.runs["cmd"].kind else {
        panic!("expected command target");
    };
    assert_eq!(*threads, None);

    let told = |unit, key| explain_target(&loaded, unit, key).expect("explain");
    let tsc = told("ts-check", "typescript.typecheck.threads");
    assert!(tsc.applies && !tsc.in_pass_key, "{tsc:?}");
    let rustfmt = told("rs-fmt", "format.threads");
    assert!(rustfmt.applies && !rustfmt.in_pass_key, "{rustfmt:?}");
    for (unit, key, why) in [
        (
            "py-mypy",
            "python.typecheck.threads",
            "mypy has no thread setting",
        ),
        // Clippy runs on two rungs, so the rung is the reason and not the runner.
        ("rs-clippy", "typecheck.threads", "whose rung is Lint"),
        // A unit takes no `threads` of its own, but a ceiling can be in force.
        ("py-lint", "threads", "its ceiling is python.lint.threads"),
        (
            "rs-clippy",
            "target.rs-clippy.threads",
            "its ceiling is rust.lint.threads",
        ),
    ] {
        let told = told(unit, key);
        assert!(!told.applies, "{told:?}");
        let reason = told.not_applicable_reason.expect("a reason");
        assert!(reason.contains(why), "{reason}");
    }
}

#[test]
fn a_setting_that_changes_what_is_checked_is_refused_in_every_table() {
    for key in [
        "typescript.typecheck.skip-lib-check",
        "typescript.typecheck.strict",
        "typescript.lint.rules",
        "python.lint.select",
        "python.typecheck.strict",
        "python.typecheck.mypy.plugins",
        "go.test.race",
        "go.test.short",
        "go.tags",
    ] {
        let faults = project(&format!("{key} = true\n"))
            .load(&[], &[])
            .expect_err(key);
        let codes: Vec<_> = faults.iter().map(|d| d.code.id).collect();
        assert_eq!(codes, [code::FORBIDDEN_SETTING.id], "{key}");
    }
}

#[test]
fn a_refused_setting_names_the_place_where_it_can_be_set() {
    for (key, place) in [
        ("python.test.hashseed", "PYTHONHASHSEED"),
        ("python.lint.optimize", "PYTHONOPTIMIZE"),
        ("python.test.filterwarnings", "pyproject.toml"),
        ("typescript.format.ignore-patterns", "oxfmt"),
        ("typescript.lint.rules", "the oxlint config"),
        ("go.test.race", "`GOFLAGS` in the `env` of the target"),
        ("go.test.cgo-enabled", "`CGO_ENABLED` in the `env`"),
    ] {
        let faults = project(&format!("{key} = true\n"))
            .load(&[], &[])
            .expect_err(key);
        let said = &faults[0].cause;
        assert!(said.contains(place), "{said}");
        assert_eq!(
            said.contains("pyproject"),
            place == "pyproject.toml",
            "{said}"
        );
    }
}
