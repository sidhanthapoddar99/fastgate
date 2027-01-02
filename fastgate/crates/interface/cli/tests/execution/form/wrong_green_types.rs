//! A type check, and a lint that compiles, read files of boundaries that theirs doesn't use. An
//! edit to one starts them again, and no other edit does.

use super::{Project, lock, package};
use serde_json::Value;

/// Clippy takes one exact release only.
const PIN: &str = include_str!("../../../../../../rust-toolchain.toml");
/// It takes the type of `a` from the JSON file, as TypeScript does.
const TSC: &str = r#"
if [ "$1" = "--version" ]; then echo 'Version 7.0.2'; exit 0; fi
case "$*" in *--showConfig*) echo '{"compilerOptions":{}}'; exit 0 ;; esac
list() { echo "$(cd .. && pwd)/shared/data.json"; echo "$PWD/a.ts"; echo "$PWD/a.test.ts"; }
case "$*" in *--listFilesOnly*) list; exit 0 ;; esac
grep -q '"a": *[0-9]' ../shared/data.json && { list; exit 0; }
echo "a.ts(2,14): error TS2322: Type 'string' is not assignable to type 'number'."
list
exit 1
"#;
/// It follows the import of `api/a.py`.
const MYPY: &str = r#"
if [ "$1" = "--version" ]; then echo 'mypy 2.4.1 (compiled: yes)'; exit 0; fi
echo "LOG:  Found source: BuildSource(path='api/a.py', module='api.a', has_text=False, base_dir='.', followed=False)" >&2
echo "LOG:  Parsing api/a.py (api.a)" >&2
echo "LOG:  Parsing common/one.py (common.one)" >&2
echo "LOG:  Loaded graph with 2 nodes (0.002 sec)" >&2
grep -q int common/one.py && { echo "LOG:  Build finished in 0.001 seconds with 2 modules, and 0 errors" >&2; exit 0; }
echo "LOG:  Build finished in 0.001 seconds with 2 modules, and 1 errors" >&2
echo '{"file":"api/a.py","line":2,"column":0,"message":"no int","hint":null,"code":"assignment","severity":"error"}'
exit 1
"#;
const NO_LINT: &str = "lint: false\nformat: false\n";

fn web(reads: &str) -> Project {
    let boundary = format!("language: typescript\npaths: [web/**]\nroot: web\n{NO_LINT}{reads}\n");
    Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/web.yaml", &boundary),
        (".fastgate/boundaries/shared.yaml", "paths: [shared/**]\n"),
        (
            ".fastgate/languages/typescript.yaml",
            "tools:\n  typecheck: { name: tsc, version: 7.0.2, run: [sh, ./tsc] }\n",
        ),
        (
            "web/a.ts",
            "import data from '../shared/data.json';\nexport const x: number = data.a;\n",
        ),
        ("web/a.test.ts", ""),
        ("web/tsc", TSC),
        ("web/tsconfig.json", "{}"),
        ("shared/data.json", "{\"a\": 1}\n"),
        ("shared/unread.json", "{}\n"),
    ])
}

/// What the gate did on the rung `rung`.
fn rung(project: &Project, words: &[&str], rung: &str) -> String {
    let (report, _) = project.ask(words);
    let all = report["kinds"].as_array().expect("rungs");
    let ours = all.iter().find(|at| at["name"] == rung);
    let status = ours.map_or(&Value::Null, |at| &at["status"]);
    status
        .as_str()
        .unwrap_or_else(|| panic!("{report:#}"))
        .to_owned()
}

/// Edits `read`, which the check of `on` reads, and then `unread`, which nothing does.
fn only_a_read_file_starts_it(project: &Project, on: &str, read: (&str, &str), unread: &str) {
    assert_eq!(rung(project, &["run"], on), "passed", "the start");
    let (path, text) = read;
    let before = std::fs::read_to_string(project.root().join(path)).expect("a file");
    project.write(path, text);
    assert_eq!(
        rung(project, &["run", "--delta", "HEAD"], on),
        "failed",
        "{path}"
    );
    project.write(path, &before);
    // It was not green, so it is asked once more, and its pass over the same files answers.
    assert_eq!(
        rung(project, &["run", "--delta", "HEAD"], on),
        "passed",
        "{path} as before"
    );
    project.write(unread, "x = 2\n");
    assert_eq!(
        rung(project, &["run", "--delta", "HEAD"], on),
        "no_work",
        "{unread}"
    );
}

#[test]
fn an_edit_of_a_json_file_that_gives_types_starts_the_type_check() {
    let read = ("shared/data.json", "{\"a\": \"text\"}\n");
    only_a_read_file_starts_it(&web("test: false"), "types", read, "shared/unread.json");
}

/// It takes a whole folder by the settings of TypeScript, so also a new file there.
#[test]
fn a_file_without_a_boundary_starts_the_type_check_that_takes_it() {
    let project = web("test: false");
    std::fs::remove_file(project.root().join(".fastgate/boundaries/shared.yaml")).expect("removed");
    project.commit("nobody has the JSON");
    let read = ("shared/data.json", "{\"a\": \"text\"}\n");
    only_a_read_file_starts_it(&project, "types", read, "shared/notes.txt");
    project.write("shared/new.json", "{}\n");
    assert_eq!(
        rung(&project, &["run", "--delta", "HEAD"], "types"),
        "passed"
    );
}

/// With no test selection to carry the earlier failure, even an all-reused
/// gate must report its type check before it can forget the failure.
#[test]
fn a_gate_of_types_alone_keeps_an_older_failure_until_the_pass_is_reported() {
    let project = web("test: false");
    let words = ["run", "--only", "types", "--delta", "HEAD"];
    assert_eq!(rung(&project, &["run"], "types"), "passed");
    project.write("shared/data.json", "{}\n");
    assert_eq!(rung(&project, &words, "types"), "failed");
    project.commit("the bad edit");
    assert_eq!(rung(&project, &words, "types"), "failed");
    project.write("shared/data.json", "{\"a\": 1}\n");
    project.commit("restore the original input");
    let (report, exit) = project.ask(&words);
    assert_eq!(exit, 0, "{report}");
    let types = crate::common::kinds::kind(&report, "types");
    assert_eq!(types["status"], "passed", "{report}");
    assert!(types["targets"][0]["reused"].is_object(), "{report}");
    assert_eq!(rung(&project, &words, "types"), "no_work");
}

/// A machine that never ran the check has no list of what it read.
#[test]
fn the_reads_of_a_boundary_start_its_type_check_on_a_new_machine() {
    for reads in [
        "test: false\nreads: [shared/data.json]",
        "test: { unit: { tool: bun, reads: [shared/data.json] } }",
    ] {
        let project = web(reads);
        project.write("shared/data.json", "{\"a\": \"text\"}\n");
        assert_eq!(
            rung(&project, &["run", "--delta", "HEAD"], "types"),
            "failed",
            "{reads}"
        );
    }
}

#[test]
fn an_edit_of_a_python_module_that_gives_types_starts_the_type_check() {
    let boundary = format!("language: python\npaths: [api/**]\n{NO_LINT}test: false\n");
    let common = boundary.replace("api", "common") + "typecheck: false\n";
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/api.yaml", &boundary),
        (".fastgate/boundaries/common.yaml", &common),
        (
            ".fastgate/languages/python.yaml",
            "tools:\n  typecheck: { name: mypy, version: 2.4.1, run: [sh, ./tools/mypy] }\n",
        ),
        ("tools/mypy", MYPY),
        ("api/a.py", "from common.one import one\nx: int = one()\n"),
        ("common/one.py", "def one() -> int: ...\n"),
        ("common/unread.py", "x = 1\n"),
    ]);
    let read = ("common/one.py", "def one() -> str: ...\n");
    only_a_read_file_starts_it(&project, "types", read, "common/unread.py");
}

/// ty doesn't say which modules it read, so its check is asked for each.
#[test]
fn ty_is_asked_for_an_edit_of_any_python_file() {
    let boundary = format!("language: python\npaths: [api/**]\n{NO_LINT}test: false\n");
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/boundaries/api.yaml", &boundary),
        (
            ".fastgate/languages/python.yaml",
            "tools: { typecheck: ty }\n",
        ),
        ("api/a.py", "from common.one import one\n"),
        ("common/one.py", "one = 1\n"),
        ("common/guide.md", "one\n"),
    ]);
    project.write("common/guide.md", "two\n");
    assert_eq!(
        rung(&project, &["run", "--delta", "HEAD"], "types"),
        "no_work"
    );
    project.write("common/one.py", "one = 2\n");
    assert_ne!(
        rung(&project, &["run", "--delta", "HEAD"], "types"),
        "no_work"
    );
}

/// Its build says what it read. A document that tests read is nothing to it.
#[test]
fn an_edit_of_a_file_that_rust_code_includes_starts_the_lint() {
    let text = "include_str!(\"../../data/word\")";
    let lib = format!("//! A.\nconst _: () = assert!({text}.len() == 3);\n#[test]\nfn it() {{}}\n");
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (
            ".fastgate/boundaries/app.yaml",
            "language: rust\npaths: [app/**]\nformat: false\nreads: [data/guide.md]\n",
        ),
        ("app/src/lib.rs", &lib),
        ("app/Cargo.toml", &package("app")),
        ("app/Cargo.lock", &lock("app")),
        ("data/word", "ok\n"),
        ("data/guide.md", "one\n"),
        ("rust-toolchain.toml", PIN),
    ]);
    only_a_read_file_starts_it(&project, "lint", ("data/word", "bad\n"), "data/guide.md");
}
