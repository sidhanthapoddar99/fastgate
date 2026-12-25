//! `fastgate check` warns when the config checks a language on one gate rung and not on the other,
//! because `fastgate gate` then cannot pass after an edit to a file of that language: the rung
//! without a check for it covers no such file.

use crate::common::{Sample, code, commit, stderr, stdout};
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
    let (one_rung, _) = waived("lint: { except: [api/two/app.py] }\n");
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

/// A target for a config of the older form, whose waivers had rules of their own.
const OLDER: &str = "[boundary.service]\npaths = [\"api/**\"]\n\n\
                     [target.api]\nboundary = \"service\"\nrunner = \"command\"\n\
                     command = [\"true\"]\n";

/// What `fastgate check` says of a project whose waiver cannot stand, and its exit code.
fn refused(config: &str, local: Option<&str>) -> (String, i32) {
    let sample = Sample::new();
    sample.write("fastgate.toml", &format!("{config}\n{OLDER}"));
    sample.write("api/app.py", "\n");
    if let Some(local) = local {
        sample.write("fastgate.local.toml", local);
    }
    commit(sample.dir.path(), "a config with a bad waiver");
    let out = sample.run(&["check"]);
    let said = format!("{}{}", stdout(&out), stderr(&out));
    (said, code(&out))
}

#[test]
fn a_waiver_names_paths_and_comes_only_from_a_committed_file() {
    let anywhere = "does not start with a folder name";
    let mut wrong = Vec::new();
    for (waiver, said) in [
        ("lint = ['**']", anywhere),
        ("lint = ['*/**']", anywhere),
        ("lint = ['**/*.*']", anywhere),
        ("lint = ['**/{*,foo}']", anywhere),
        ("lint = ['**/[^/]*']", "a character class"),
        ("lint = ['**/*.rs']", anywhere),
        ("lint = ['*.py']", anywhere),
        ("lint = ['{api,*}/x/**']", anywhere),
        ("lint = ['[a]pi/**']", "a character class"),
        ("lint = ['{api/[}],*}/**']", "a character class"),
        ("lint = ['api/[ab]/**']", "a character class"),
        (
            "lint = ['{api,web}{1,2,3,4,5,6,7,8,9}{1,2,3,4,5,6,7,8,9}{1,2}/**']",
            "brace alternatives",
        ),
        ("lint = ['*\\*']", "separates folders with `\\`"),
        ("lint = ['api\\scripts\\**']", "separates folders with `\\`"),
        ("lint = ['C:/api/**']", "names a drive"),
        ("lint = ['C:api/**']", "names a drive"),
        ("lint = ['{api,c:x}/**']", "names a drive"),
        ("lint = ['//server/share/**']", "is absolute"),
        ("lint = ['/api/**']", "is absolute"),
        ("lint = ['../api/**']", "a `..` component"),
        ("lint = ['api/{..,web}/x']", "a `..` component"),
        ("lint = ['!api/**']", "reads as a negation"),
        ("lint = ['']", "is empty"),
    ] {
        let (out, exit) = refused(&format!("[gate.without-paths]\n{waiver}"), None);
        if exit == 0 || !out.contains(said) {
            wrong.push(format!("{waiver}: wanted `{said}`, exit {exit}: {out}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let (out, _) = refused("[gate.without-paths]\nlint = ['**/*.rs']", None);
    assert!(
        out.contains("`gate.without`"),
        "the message names the whole-rung key: {out}"
    );
    let both = "[gate]\nwithout = [\"typecheck\"]\n[gate.without-paths]\ntypecheck = [\"api/**\"]";
    let (out, exit) = refused(both, None);
    assert_ne!(exit, 0, "{out}");
    assert!(
        out.contains("which `gate.without` already leaves out"),
        "{out}"
    );
    let local = "[gate.without-paths]\nlint = [\"api/**\"]\n";
    let (out, exit) = refused("", Some(local));
    assert_ne!(exit, 0, "{out}");
    assert!(out.contains("`gate.without-paths` is set in"), "{out}");
}
