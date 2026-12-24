//! The speed-only keys of TypeScript, Python and Go, the `parallel` of `[lint]`,
//! `[format]` and `[typecheck]`, and the settings these tables refuse.

use crate::config::common::Setup;
use fastgate_diag::codes::config as code;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::config::show::effective;
use fastgate_workspace::config::view::explain_target::explain_target;
use serde_json::json;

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
fn a_tool_reads_the_narrowest_word_of_its_category_and_language() {
    let loaded = loaded(
        "[lint]\nparallel = false\n[format]\nparallel = true\n[typecheck]\nparallel = false\n\
         [python]\nparallel = false\n[python.lint]\nparallel = true\n[typescript.typecheck]\nparallel = true\n",
    );
    for (unit, parallel) in [
        ("py-lint", true),
        ("py-ty", false),
        ("ts-lint", false),
        ("ts-fmt", true),
        ("ts-check", true),
        ("rs-clippy", false),
        ("py-mypy", true),
        ("rs-fmt", true),
    ] {
        assert_eq!(loaded.config.checks[unit].parallel, parallel, "{unit}");
    }
    assert!(!loaded.config.runs["cmd"].kind.parallel());

    let told = |unit, key| explain_target(&loaded, unit, key).expect("explain");
    let tsc = told("ts-check", "typescript.typecheck.parallel");
    assert!(tsc.applies && !tsc.in_pass_key, "{tsc:?}");
    let rustfmt = told("rs-fmt", "format.parallel");
    assert!(rustfmt.applies && !rustfmt.in_pass_key, "{rustfmt:?}");
    for (unit, key, why) in [
        (
            "py-mypy",
            "python.typecheck.parallel",
            "mypy runs on one thread",
        ),
        // Clippy runs on two rungs, so the rung is the reason and not the runner.
        ("rs-clippy", "typecheck.parallel", "whose rung is Lint"),
        // A unit takes no `parallel` of its own, but a wide one can be in force.
        ("py-lint", "parallel", "it reads python.lint.parallel"),
        (
            "rs-clippy",
            "target.rs-clippy.parallel",
            "it reads rust.lint.parallel",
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
