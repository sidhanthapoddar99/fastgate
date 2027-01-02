//! `fastgate check` warns when the config checks a language on one gate rung and not on the other,
//! because a run then cannot pass after an edit to a file of that language: the rung
//! without a check for it covers no such file.

use crate::common::{Sample, code, commit};
use serde_json::Value;

const API: &str = "paths: [api/**]\nlanguage: python\ntest: false\n";
const RUFF: &str = "[tool.ruff]\n";
const RUFF_AND_MYPY: &str = "[tool.ruff]\n[tool.mypy]\n";

/// A Python boundary with two projects, and these `files` in the place of some of them or beside
/// them. Ruff lints both projects and mypy checks only the first, so the typecheck rung lacks the
/// Python of `api/two`.
fn project(files: &[(&str, &str)]) -> Sample {
    let sample = Sample::with_config(&[("boundaries/api.yaml", API)]);
    let usual = [
        ("api/one/pyproject.toml", RUFF_AND_MYPY),
        ("api/one/app.py", "a = 1\n"),
        ("api/two/pyproject.toml", RUFF),
        ("api/two/app.py", "a = 1\n"),
    ];
    for (file, text) in usual.iter().chain(files) {
        sample.write(file, text);
    }
    commit(sample.dir.path(), "a config with gate checks");
    sample
}

/// The warnings with the code `id` that `fastgate check` gives for `sample`, which must pass.
fn warned(sample: &Sample, id: &str) -> Vec<Value> {
    let (doc, out) = sample.json(&["check"]);
    assert_eq!(code(&out), 0, "a warning never fails the check: {doc}");
    let diagnostics = doc["diagnostics"].as_array().expect("diagnostics");
    let of = diagnostics.iter().filter(|d| d["code"] == id);
    of.cloned().collect()
}

fn one_rung(files: &[(&str, &str)]) -> Vec<Value> {
    warned(&project(files), "FG9017")
}

#[test]
fn check_names_a_language_that_only_one_gate_rung_checks() {
    let found = one_rung(&[]);
    assert_eq!(found.len(), 1, "{found:?}");
    let warning = &found[0];
    assert_eq!(warning["severity"], "warning", "{warning}");
    let text = warning.to_string();
    for said in [
        "Python",
        "`api.lint-api-two`",
        "the typecheck rung",
        "`tools: { typecheck: mypy }` in `.fastgate/languages/python.yaml`",
        "or leave its folder out with `except` below `typecheck`",
    ] {
        assert!(text.contains(said), "{said}: {warning}");
    }
}

/// mypy in the second project too.
const BOTH_RUNGS: (&str, &str) = ("api/two/pyproject.toml", RUFF_AND_MYPY);

#[test]
fn no_warning_when_both_rungs_check_the_language() {
    assert_eq!(one_rung(&[BOTH_RUNGS]), Vec::<Value>::new());
}

#[test]
fn no_warning_for_a_rung_the_gate_leaves_out() {
    let without = "gate: { without: [typecheck] }\n";
    let found = one_rung(&[
        (".fastgate/fastgate.yaml", without),
        ("api/one/pyproject.toml", RUFF),
    ]);
    assert_eq!(found, Vec::<Value>::new());
}

/// Oxlint also lints JavaScript, and the gate asks no type check of a JavaScript file that no
/// `tsconfig.json` checks, so a folder with no TypeScript needs no typecheck.
#[test]
fn no_warning_for_a_typescript_tool_in_a_folder_with_no_typescript() {
    let web = "paths: [web/**]\nlanguage: typescript\ntest: false\nformat: false\n";
    let typed = "{ \"devDependencies\": { \"oxlint\": \"1.98.0\", \"typescript\": \"7.0.2\" } }\n";
    let plain = "{ \"devDependencies\": { \"oxlint\": \"1.98.0\" } }\n";
    for (file, count) in [("web/two/index.js", 0), ("web/two/index.ts", 1)] {
        let found = one_rung(&[
            BOTH_RUNGS,
            (".fastgate/boundaries/web.yaml", web),
            ("web/one/package.json", typed),
            ("web/one/tsconfig.json", "{}\n"),
            ("web/one/index.ts", "export {};\n"),
            ("web/two/package.json", plain),
            (file, "export {};\n"),
        ]);
        assert_eq!(found.len(), count, "{file}: {found:?}");
    }
}

/// Two projects of Python that both rungs check, and a Rust package with this boundary `core`.
fn with_rust(core: &str) -> Vec<Value> {
    let manifest = "[package]\nname = \"core\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
    one_rung(&[
        BOTH_RUNGS,
        (".fastgate/boundaries/core.yaml", core),
        ("core/Cargo.toml", manifest),
        ("core/Cargo.lock", "version = 4\n"),
        ("core/build.rs", "fn main() {}\n"),
        ("core/src/lib.rs", "\n"),
    ])
}

/// A passing lint Clippy has type-checked every module it checked, so the gate's typecheck rung
/// takes its coverage, and no second Clippy check is needed for it.
#[test]
fn a_lint_of_clippy_answers_the_typecheck_rung_itself() {
    let core = "paths: [core/**]\nlanguage: rust\ntest: false\n";
    assert_eq!(with_rust(core), Vec::<Value>::new());
}

/// A type check proves no lint, so Clippy on the typecheck rung alone still leaves Rust unlinted
/// where the boundary that turned the lint off does not reach.
#[test]
fn a_typecheck_of_clippy_still_needs_a_lint() {
    let core = "paths: [core/src/**]\nlanguage: rust\ntest: false\nlint: false\n";
    let found = with_rust(core);
    assert_eq!(found.len(), 1, "{found:?}");
    let text = found[0].to_string();
    for said in [
        "Rust",
        "`core.typecheck`",
        "the lint rung",
        "take `lint: false` out",
    ] {
        assert!(text.contains(said), "{said}: {text}");
    }
}

/// The FG9017 and FG9020 warnings that `fastgate check` gives with these lines in the boundary
/// `api`.
fn waived(lines: &str) -> (Vec<Value>, Vec<Value>) {
    let sample = project(&[(".fastgate/boundaries/api.yaml", &format!("{API}{lines}"))]);
    (warned(&sample, "FG9017"), warned(&sample, "FG9020"))
}

/// A path the typecheck rung leaves unchecked on purpose needs no typecheck, but a file of the
/// language that no waiver names still does.
#[test]
fn a_waiver_answers_only_the_files_it_names() {
    // A `typecheck` that says anything is there for each project, so here another boundary has none.
    for (paths, count) in [("api/two/app.py", 0), ("'api/two/app.py.d/**'", 1)] {
        let unchecked = format!(
            "paths: [{paths}]\nlanguage: python\ntest: false\nlint: false\nformat: false\n\
             typecheck: false\n"
        );
        let found = one_rung(&[(".fastgate/boundaries/scratch.yaml", &unchecked)]);
        assert_eq!(found.len(), count, "a path component is whole: {found:?}");
    }
    let (one_rung, stale) = waived("typecheck: { except: [api/two/app.py] }\n");
    assert_eq!(one_rung, Vec::<Value>::new());
    assert_eq!(stale, Vec::<Value>::new());
    // A lint waiver does not excuse the typecheck rung.
    let kept = format!("{API}lint: {{ except: [api/two/app.py] }}\n");
    let one_rung = self::one_rung(&[
        (".fastgate/boundaries/api.yaml", &kept),
        ("api/two/other.py", "b = 2\n"),
    ]);
    assert_eq!(one_rung.len(), 1, "{one_rung:?}");
}

#[test]
fn check_warns_about_a_waiver_that_matches_no_tracked_file() {
    let (_, stale) = waived(
        "typecheck: { except: [api/two/app.py, 'api/gone/**'] }\nlint: { except: ['api/one/*.py'] }\n",
    );
    assert_eq!(stale.len(), 1, "{stale:?}");
    let text = stale[0].to_string();
    assert_eq!(stale[0]["severity"], "warning", "{text}");
    assert!(text.contains("`api/gone/**`"), "{text}");
    assert!(text.contains("the `except` below `typecheck`"), "{text}");
}

/// The working tree is the truth: a tracked file deleted from disk, its deletion not yet staged,
/// counts as gone for every check of the config against the files.
#[test]
fn a_waiver_whose_only_file_was_deleted_from_disk_is_stale() {
    let api = format!("{API}lint: {{ except: [api/one/old.py] }}\n");
    let sample = project(&[
        (".fastgate/boundaries/api.yaml", &api),
        ("api/one/old.py", "a = 1\n"),
    ]);
    assert_eq!(warned(&sample, "FG9020"), Vec::<Value>::new());
    std::fs::remove_file(sample.dir.path().join("api/one/old.py")).unwrap();
    let stale = warned(&sample, "FG9020");
    assert_eq!(stale.len(), 1, "{stale:?}");
    assert!(
        stale[0].to_string().contains("`api/one/old.py`"),
        "{stale:?}"
    );
}

/// A lint, format, or typecheck whose files are all left out by `except` is not created, gets no
/// missing-tool warning or hint from `fastgate check`, and is never started by `fastgate run`.
#[test]
fn a_check_whose_files_are_all_left_out_by_except_needs_no_tool_and_does_not_run() {
    let sample = Sample::with_config(&[
        (
            "languages/typescript.yaml",
            "typecheck: false\nlint:\n  except: [scripts/**]\nformat:\n  except: [scripts/**]\n",
        ),
        (
            "languages/python.yaml",
            "lint: false\ntypecheck:\n  except: [pyscripts/**]\n",
        ),
        (
            "boundaries/ctl.yaml",
            "paths: [scripts/**]\nlanguage: typescript\ntest: false\n",
        ),
        (
            "boundaries/pyctl.yaml",
            "paths: [pyscripts/**]\nlanguage: python\ntest: false\n",
        ),
        (
            "boundaries/ok.yaml",
            "paths: [ok/**]\ncustom:\n  \
             pass: { type: test, run: ['true'], reads: [] }\n  \
             oklint: { type: lint, run: ['true'], reads: [] }\n  \
             oktypes: { type: typecheck, run: ['true'], reads: [] }\n",
        ),
    ]);
    sample.write("scripts/a.ts", "export const a = 1;\n");
    sample.write("pyscripts/a.py", "a: int = 1\n");
    sample.write("ok/keep.txt", "ok\n");
    commit(sample.dir.path(), "all-excluded checks");

    let (check, out) = sample.json(&["check"]);
    assert_eq!(code(&out), 0, "{check}");
    assert!(
        !check.to_string().contains("oxlint")
            && !check.to_string().contains("oxfmt")
            && !check.to_string().contains("mypy"),
        "check must not mention missing tools for all-excluded boundaries: {check}"
    );

    let (gate, out) = sample.json(&["run"]);
    assert_eq!(code(&out), 0, "{gate}");
    let text = gate.to_string();
    assert!(!text.contains("ctl.lint"), "{gate}");
    assert!(!text.contains("ctl.format"), "{gate}");
    assert!(!text.contains("pyctl.typecheck"), "{gate}");
    assert!(!text.contains("FG9002"), "{gate}");
}

#[test]
fn a_project_without_a_test_runs_its_other_checks() {
    let sample = Sample::with_config(&[
        ("fastgate.yaml", "gate: { without: [lint, typecheck] }\n"),
        (
            "boundaries/api.yaml",
            "paths: [api/**]\nlanguage: python\ntest: false\ncustom:\n  check: { type: check, run: ['true'], reads: [] }\n",
        ),
    ]);
    sample.write("api/app.py", "pass\n");
    commit(sample.dir.path(), "only a check");
    for args in [&["run"][..], &["run"]] {
        let out = sample.run(args);
        let text = crate::common::stdout(&out);
        assert_eq!(code(&out), 0, "{text} {}", crate::common::stderr(&out));
        assert!(text.contains("no test here yet"), "{text}");
    }
    let miss = sample.run(&["run", "--filter", "absent"]);
    assert_ne!(code(&miss), 0);
}

#[test]
fn a_project_without_tests_reuses_a_check_without_reads_only_until_an_edit() {
    let sample = Sample::with_config(&[
        ("fastgate.yaml", "gate: { without: [lint, typecheck] }\n"),
        (
            "boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  check: { type: check, run: [grep, -q, good, inputs] }\n",
        ),
    ]);
    sample.write("api/file", "api\n");
    sample.write("inputs", "good\n");
    commit(sample.dir.path(), "only a check without reads");
    let run = |exit| {
        let out = sample
            .kept_command()
            .args(["run", "--json"])
            .output()
            .unwrap();
        crate::common::assert_json_exit(&out, exit)
    };
    assert!(run(0)["lease"].is_string());
    let again = run(0);
    assert!(again["lease"].is_null(), "{again:#}");
    assert!(again["targets"][0]["reused"].is_object(), "{again:#}");
    sample.write("inputs", "bad\n");
    run(1);
}

#[test]
fn a_gate_without_tests_detects_a_lint_edit_before_reusing_a_check() {
    let sample = Sample::with_config(&[
        ("fastgate.yaml", "gate: { without: [typecheck] }\n"),
        (
            "boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  \
             rewrite: { type: lint, run: [sh, -c, 'if grep -q edit api/trigger; then echo bad > api/input; fi'], reads: [api/trigger] }\n  \
             check: { type: check, run: [grep, -q, good, api/input], reads: [api/input] }\n",
        ),
    ]);
    sample.write("api/trigger", "keep\n");
    sample.write("api/input", "good\n");
    commit(sample.dir.path(), "one lint and one check");
    let run = |exit| {
        let out = sample
            .kept_command()
            .args(["run", "--json"])
            .output()
            .unwrap();
        crate::common::assert_json_exit(&out, exit)
    };
    run(0);
    let again = run(0);
    assert!(again["lease"].is_null(), "{again}");
    sample.write("api/trigger", "edit\n");
    let moved = run(3);
    assert!(
        moved["diagnostics"].to_string().contains("FG9013"),
        "{moved}"
    );
    assert_eq!(
        std::fs::read_to_string(sample.dir.path().join("api/input")).unwrap(),
        "bad\n"
    );
}
