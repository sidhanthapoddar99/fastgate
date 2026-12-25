//! `strict: [unowned-code]`: a change with a file that no boundary has makes the gate red.

use crate::common::{Sample, commit, document};
use serde_json::Value;

const MAIN: &str = ".fastgate/fastgate.yaml";
const STRICT: &str = "gate: { without: [lint, typecheck] }\nstrict: [unowned-code]\n";

/// A project with one boundary, and a table from before the word that belongs to none.
fn project(main: &str) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    std::fs::remove_file(root.join("fastgate.toml")).expect("the old config");
    std::fs::remove_dir_all(root.join(".fastgate")).expect("the old folder");
    std::fs::create_dir_all(root.join(".fastgate/boundaries")).expect("a folder");
    for (file, text) in [
        (MAIN, main),
        (".fastignore", "/scratch/\n"),
        (
            ".fastgate/boundaries/web.yaml",
            "paths: [web/**]\ncustom:\n  ui: { type: test, run: [cat, web/input], reads: [] }\n",
        ),
        ("web/input", "first"),
        ("old/table.csv", "first"),
        ("old/gone.csv", "first"),
    ] {
        sample.write(file, text);
    }
    commit(root, "the config");
    sample
}

fn told(sample: &Sample, args: &[&str]) -> (Value, i32) {
    let mut command = sample.kept_command();
    document(
        &command
            .args(args)
            .arg("--json")
            .output()
            .expect("fastgate starts"),
    )
}

/// The fault of the files that no boundary has, wherever the report holds it.
fn fault(doc: &Value) -> Option<String> {
    unowned(doc, "error")
}

/// The same as a word that turns nothing red.
fn noted(doc: &Value) -> Option<String> {
    unowned(doc, "warning")
}

fn unowned(doc: &Value, severity: &str) -> Option<String> {
    match doc {
        Value::Object(fields) => {
            let own = doc["code"] == "FG2046" && doc["severity"] == severity;
            let inside = || fields.values().find_map(|at| unowned(at, severity));
            own.then(|| doc.to_string()).or_else(inside)
        }
        Value::Array(items) => items.iter().find_map(|at| unowned(at, severity)),
        _ => None,
    }
}

#[test]
fn a_change_with_a_file_that_no_boundary_has_makes_the_gate_red() {
    let sample = project(STRICT);
    sample.write("web/input", "second");
    // Each of these has its place, or none is needed.
    for file in [
        "notes.md",
        "docs/a.txt",
        "scratch/a.py",
        ".fastgate/scripts/a.sh",
    ] {
        sample.write(file, "second");
    }
    std::fs::remove_file(sample.dir.path().join("old/gone.csv")).expect("a file");
    let (doc, exit) = told(&sample, &["gate"]);
    assert_eq!((exit, fault(&doc)), (0, None), "{doc}");

    sample.write("tools/a.sh", "second");
    sample.write("old/table.csv", "second");
    sample.write("docs/conf.py", "second");
    let (doc, exit) = told(&sample, &["gate"]);
    let fault = fault(&doc).unwrap_or_else(|| panic!("no fault: {doc}"));
    assert_ne!(exit, 0, "{doc}");
    for says in [
        "`docs/conf.py`, `old/table.csv`, `tools/a.sh`",
        "put each one in a boundary or in `.fastignore`",
    ] {
        assert!(fault.contains(says), "{says}: {fault}");
    }
    for file in [
        "gone.csv",
        "notes.md",
        "docs/a.txt",
        "scratch",
        "scripts",
        "web/input",
    ] {
        assert!(!fault.contains(file), "{file}: {fault}");
    }
    // A run answers for its tests alone.
    assert_eq!(told(&sample, &["run"]).1, 0);
}

#[test]
fn a_file_from_before_the_change_is_told_by_check_and_by_a_gate_of_all_files() {
    let sample = project(STRICT);
    sample.write("web/input", "second");
    assert_eq!(told(&sample, &["gate"]).1, 0);
    for args in [&["check"][..], &["gate", "--all"]] {
        let (doc, exit) = told(&sample, args);
        let fault = fault(&doc).unwrap_or_else(|| panic!("{args:?}: {doc}"));
        assert!(
            exit != 0 && fault.contains("`old/gone.csv`, `old/table.csv`"),
            "{args:?}: {fault}"
        );
    }
    for at in 0..10 {
        sample.write(&format!("old/{at}.csv"), "");
    }
    sample.write("old/table.csv", "second");
    let (doc, _) = told(&sample, &["gate"]);
    assert!(
        fault(&doc).is_some_and(|text| text.contains("`old/9.csv`, and 1 more")),
        "{doc}"
    );
}

/// A new file is just when a person forgets the boundary, so it counts before Git tracks it. One
/// that Git or a rule leaves out does not.
#[test]
fn a_new_code_file_counts_like_a_tracked_one() {
    let sample = project(STRICT);
    for file in [".gitignore", "tools/new.py", "scratch/b.py", "made/c.py"] {
        sample.write(
            file,
            if file == ".gitignore" {
                "made\n"
            } else {
                "second"
            },
        );
    }
    let only_new = |text: &str| {
        text.contains("tools/new.py") && !text.contains("scratch/") && !text.contains("made/")
    };
    for args in [&["check"][..], &["gate"], &["gate", "--all"]] {
        let (doc, exit) = told(&sample, args);
        let fault = fault(&doc).unwrap_or_else(|| panic!("{args:?}: {doc}"));
        assert!(exit != 0 && only_new(&fault), "{args:?}: {fault}");
    }
    sample.write(MAIN, "gate: { without: [lint, typecheck] }\n");
    for args in [&["check"][..], &["gate"], &["run"], &["plan"]] {
        let (doc, exit) = told(&sample, args);
        let note = noted(&doc).unwrap_or_else(|| panic!("{args:?}: {doc}"));
        assert!(exit == 0 && only_new(&note), "{args:?}: {note}");
    }
}

/// An edit of a test tool's settings brings its tests back, so they have an owner. The same names
/// beside no test of the tool are files like any other.
#[test]
fn the_settings_of_a_test_tool_have_an_owner() {
    let sample = project(STRICT);
    for (file, text) in [
        ("api/tests/test_a.py", ""),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\nlanguage: python\nlint: false\nformat: false\n",
        ),
        ("conftest.py", ""),
        ("pytest.ini", "[pytest]\n"),
        ("tools/conftest.py", ""),
    ] {
        sample.write(file, text);
    }
    let strict = told(&sample, &["check"]).0;
    sample.write(MAIN, "gate: { without: [lint, typecheck] }\n");
    let quiet = told(&sample, &["check"]).0;
    for named in [fault(&strict), noted(&quiet)] {
        let named = named.unwrap_or_else(|| panic!("nothing is named: {strict} {quiet}"));
        assert!(named.contains("`tools/conftest.py`"), "{named}");
        assert!(
            !named.contains("`conftest.py`") && !named.contains("pytest.ini"),
            "{named}"
        );
    }
}

/// Every target counts a lock file, so an edit of one brings all of them back, and what tells Git or
/// an editor something counts for none.
#[test]
fn a_file_that_needs_no_boundary_is_not_named() {
    let sample = project(STRICT);
    let none = [
        ".gitignore",
        ".gitattributes",
        ".editorconfig",
        "web2/.gitkeep",
        "LICENSE",
    ];
    for file in none
        .into_iter()
        .chain([".mise.toml", "uv.lock", "tools/uv.lock"])
    {
        sample.write(file, "");
    }
    for args in [&["check"][..], &["gate", "--all"]] {
        let doc = told(&sample, args).0;
        let fault = fault(&doc).unwrap_or_else(|| panic!("{args:?}: {doc}"));
        let named = "no boundary has `old/gone.csv`, `old/table.csv`, `tools/uv.lock`\"";
        assert!(fault.contains(named), "{args:?}: {fault}");
    }
}

#[test]
fn without_the_word_the_gate_passes_the_same_change() {
    let sample = project("gate: { without: [lint, typecheck] }\n");
    sample.write("web/input", "second");
    sample.write("tools/a.sh", "second");
    let (doc, exit) = told(&sample, &["gate"]);
    assert_eq!((exit, fault(&doc)), (0, None), "{doc}");
}
