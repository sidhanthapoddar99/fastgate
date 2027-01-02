//! A boundary of the files in `.fastgate/` names each of its Rust packages, and starts Cargo in the
//! folder of the workspace with the project's own variables and wrapper. A run over a change still
//! runs only the packages of that list which the change reaches.

use crate::common::cargo::{generate_lockfile, write_crate};
use crate::common::{Sample, assert_reused, commit, document, target};
use serde_json::Value;
use std::path::{Path, PathBuf};

const QUIET: &str = "lint: false\nformat: false\ntypecheck: false\ncase-limit: 2m\n";
const CHANGED: [&str; 5] = ["run", "--only", "tests", "--changed", "HEAD"];

/// A workspace in `rust/` of the packages `low`, `high`, which is built from `low`, and `apart`. Each
/// test notes its name, and only with the variable and the wrapper of the project.
struct Project {
    sample: Sample,
    notes: PathBuf,
}

impl Project {
    /// `manifest` is that of the workspace, and `boundaries` are the files of that folder.
    fn new(manifest: &str, boundaries: &[(&str, &str)]) -> Self {
        let all = "checks: { env: { MODE: fast }, wrap: [env, WRAPPED=yes] }\n";
        let sample = Sample::with_config(&[("fastgate.yaml", all)]);
        let notes = sample.dir.path().join(".git/ran");
        let project = Self { sample, notes };
        let root = project.root();
        project.sample.write(".gitignore", "target\n");
        for (name, text) in boundaries {
            let text = format!("{QUIET}{text}");
            let file = format!(".fastgate/boundaries/{name}.yaml");
            project.sample.write(&file, &text);
        }
        let on_low = "[dependencies]\nlow = { path = '../low' }\n";
        for (name, extra) in [("low", ""), ("high", on_low), ("apart", "")] {
            write_crate(root, &format!("rust/{name}"), extra, "");
            project.edit(&format!("{name}/src/lib.rs"), "first");
        }
        project.edit("high/tests/it.rs", "first");
        project.sample.write("rust/Cargo.toml", manifest);
        if manifest.contains("[package]") {
            project.edit("src/lib.rs", "first");
        }
        project.sample.write("docs/text", "first");
        project.sample.write("docs/more", "first");
        generate_lockfile(&root.join("rust"));
        commit(root, "a workspace");
        project
    }

    fn root(&self) -> &Path {
        self.sample.dir.path()
    }

    /// Gives the source `path` of the workspace the content that `comment` names. Its test notes
    /// `path` without the ending.
    fn edit(&self, path: &str, comment: &str) {
        let name = path.replace("/src/lib.rs", "").replace(".rs", "");
        let ran = &self.notes;
        let text = format!(
            "#[test]\nfn it() {{\n    use std::io::Write;\n    \
             assert_eq!(std::env::var(\"MODE\").as_deref(), Ok(\"fast\"));\n    \
             assert_eq!(std::env::var(\"WRAPPED\").as_deref(), Ok(\"yes\"));\n    \
             let ran = std::fs::OpenOptions::new().create(true).append(true).open({ran:?});\n    \
             ran.unwrap().write_all(b\"{name}\\n\").unwrap();\n}}\n// {comment}\n"
        );
        self.sample.write(&format!("rust/{path}"), &text);
    }

    /// The report of a green `fastgate` with `words`, after the tests `fresh` ran.
    #[track_caller]
    fn ran(&self, words: &[&str], fresh: &[&str]) -> Value {
        let mut command = self.sample.kept_command();
        let out = command.args(words).arg("--json").output();
        let (report, exit) = document(&out.expect("the binary runs"));
        assert_eq!(exit, 0, "{words:?}: {report:#}");
        let notes = std::fs::read_to_string(&self.notes).unwrap_or_default();
        let _ = std::fs::remove_file(&self.notes);
        let mut names: Vec<_> = notes.lines().collect();
        names.sort_unstable();
        assert_eq!(names, fresh, "{words:?}: {report:#}");
        report
    }

    /// What `fastgate` with `words` prints when it ends with `exit`.
    #[track_caller]
    fn ended(&self, words: &[&str], exit: i32) -> String {
        let out = self.sample.kept_command().args(words).output();
        let out = out.expect("the binary runs");
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert_eq!(out.status.code(), Some(exit), "{words:?}: {text}");
        text
    }
}

fn built(report: &Value, name: &str) -> String {
    let built = target(report, name)["rust_build"].as_str();
    built.unwrap_or("not").to_owned()
}

const MEMBERS: &str = "[workspace]\nresolver = '3'\nmembers = ['apart', 'high', 'low']\n";
const RUST: &str = "language: rust\npaths: [rust/**]\n";
const DOCS: &str = "paths: [docs/**]\ncustom:\n  look: { type: test, run: [cat, docs/text], \
                    reads: [docs/more] }\n";

#[test]
fn an_edit_runs_the_packages_of_the_list_that_it_reaches() {
    let project = Project::new(MEMBERS, &[("docs", DOCS), ("rust", RUST)]);
    let all = ["apart", "high", "high/tests/it", "low"];
    // The build folder holds no whole build yet, so the first part builds alone.
    project.edit("apart/src/lib.rs", "before the whole");
    let first = project.ran(&CHANGED, &["apart"]);
    assert_eq!(built(&first, "rust.unit"), "alone", "{first:#}");
    project.ran(&["run", "rust.unit"], &all);
    for (path, fresh) in [
        ("apart/src/lib.rs", &["apart"][..]),
        ("low/src/lib.rs", &["high", "high/tests/it", "low"]),
        ("high/tests/it.rs", &["high/tests/it"]),
    ] {
        project.edit(path, "edited");
        let part = project.ran(&CHANGED, fresh);
        assert_eq!(built(&part, "rust.unit"), "whole", "{part:#}");
        // The pass is of that part alone: it answers the same run, and no whole one.
        assert_reused(&project.ran(&CHANGED, &[]), &["rust.unit"]);
        project.ran(&["run", "rust.unit"], &all);
        commit(project.root(), path);
    }
    // Both count for another check alone, one by its command, so they keep no package in the run.
    for text in ["docs/text", "docs/more"] {
        project.edit("apart/src/lib.rs", text);
        project.sample.write(text, "edited");
        let both = project.ran(&CHANGED, &["apart"]);
        assert_eq!(target(&both, "docs.look")["status"], "passed", "{both:#}");
        commit(project.root(), text);
    }
    project.edit("apart/src/lib.rs", "edited beside `low`");
    // What reaches each package is a run of the whole list, so its pass is one too.
    project.edit("low/src/lib.rs", "edited beside `apart`");
    project.ran(&CHANGED, &all);
    assert_reused(&project.ran(&["run", "rust.unit"], &[]), &["rust.unit"]);
}

/// The packages that Cargo takes without a word are not all those of the boundary.
#[test]
fn the_list_counts_and_not_what_cargo_takes_by_default() {
    let defaults = format!("{MEMBERS}default-members = ['apart']\n");
    let package =
        format!("[package]\nname = 'top'\nversion = '0.1.0'\nedition = '2024'\n{MEMBERS}");
    for (manifest, own) in [(defaults, None), (package, Some("src/lib"))] {
        let project = Project::new(&manifest, &[("rust", RUST)]);
        project.edit("low/src/lib.rs", "edited");
        project.ran(&CHANGED, &["high", "high/tests/it", "low"]);
        commit(project.root(), "low");
        if let Some(own) = own {
            project.edit(&format!("{own}.rs"), "edited");
            project.ran(&CHANGED, &[own]);
        }
    }
}

/// An edit there reaches no test, so its build is all that can be red, and it says nothing of the
/// others.
#[test]
fn an_edit_of_a_package_without_a_test_only_builds_it() {
    let project = Project::new(MEMBERS, &[("docs", DOCS), ("rust", RUST)]);
    let bare = |text: &str| project.sample.write("rust/apart/src/lib.rs", text);
    bare("pub fn first() {}\n");
    commit(project.root(), "no test in `apart`");
    let whole = ["run", "rust.unit"];
    let all = ["high", "high/tests/it", "low"];
    project.ran(&whole, &all);
    bare("pub fn second() {}\n");
    // Nothing is kept of it, for the part or for the whole. The second one has a check beside it.
    for text in ["first", "second"] {
        project.sample.write("docs/text", text);
        let part = project.ran(&CHANGED, &[]);
        let row = target(&part, "rust.unit");
        assert_eq!(row["status"], "passed", "{part:#}");
        assert_eq!(row["untested"], serde_json::json!(["apart"]), "{part:#}");
        assert!(row["reused"].is_null(), "{part:#}");
    }
    for words in [
        &CHANGED[..],
        &[
            "run",
            "--only",
            "tests",
            "--delta",
            "HEAD",
            "--max-memory",
            "4GiB",
        ],
    ] {
        let text = project.ended(words, 0);
        let line = "untested: rust.unit: no test reaches this change; built apart\n";
        assert!(text.contains(line), "{text}");
    }
    project.ended(&[&CHANGED[..], &["--filter", "absent"]].concat(), 2);
    project.ran(&whole, &all);
    bare("pub fn third( {}\n");
    project.ended(&CHANGED, 1);
    bare("pub fn first() {}\n");
    assert_reused(&project.ran(&whole, &[]), &["rust.unit"]);
}

/// Nothing there was left out for the edit, so what is wrong is the list.
#[test]
fn a_list_without_any_test_stays_red() {
    let own = "language: rust\npaths: [rust/apart/**, rust/Cargo.*]\n";
    let project = Project::new(MEMBERS, &[("own", own)]);
    let bare = |text: &str| project.sample.write("rust/apart/src/lib.rs", text);
    bare("pub fn first() {}\n");
    commit(project.root(), "no test in `apart`");
    bare("pub fn second() {}\n");
    let text = project.ended(&CHANGED, 1);
    assert!(text.contains("it selected no test case"), "{text}");
}

/// A group of several Rust packages where none has any test must stay red when narrowed to one
/// edited package, matching a whole run of the group.
#[test]
fn a_group_of_several_packages_without_any_test_stays_red_when_narrowed() {
    let own = "language: rust\npaths: [rust/low/**, rust/apart/**, rust/Cargo.*]\n";
    let project = Project::new(MEMBERS, &[("own", own)]);
    project
        .sample
        .write("rust/apart/src/lib.rs", "pub fn a() {}\n");
    project
        .sample
        .write("rust/low/src/lib.rs", "pub fn b() {}\n");
    commit(project.root(), "two bare crates without tests");
    let whole = project.ended(&["run", "own.unit"], 1);
    assert!(whole.contains("it selected no test case"), "{whole}");
    project
        .sample
        .write("rust/apart/src/lib.rs", "pub fn a() -> i32 { 1 }\n");
    let narrowed = project.ended(&CHANGED, 1);
    assert!(narrowed.contains("it selected no test case"), "{narrowed}");
}

/// Cargo reads its settings from the folder that it starts in. Here only those in `rust/` say where
/// `low` is, so asked from the project's folder it knows nothing of the workspace.
#[test]
fn cargo_is_asked_in_the_folder_where_the_tests_start() {
    let project = Project::new(MEMBERS, &[("rust", RUST)]);
    let root = project.root();
    write_crate(root, "rust/high", "[dependencies]\nlow = '0.1'\n", "");
    project.edit("high/src/lib.rs", "first");
    let place = "[patch.crates-io]\nlow = { path = 'low' }\n";
    project.sample.write("rust/.cargo/config.toml", place);
    generate_lockfile(&root.join("rust"));
    commit(root, "a place for `low`");
    project.edit("low/src/lib.rs", "edited");
    project.ran(&CHANGED, &["high", "high/tests/it", "low"]);
}

/// Cargo watches all files of a package whose build script names none, its manifest among them. That
/// says nothing of the other packages. A file that a script names and that no package has needs no
/// reason beside that of its boundary.
#[test]
fn what_a_build_script_reads_leaves_each_other_run_narrow() {
    let project = Project::new(MEMBERS, &[("rust", RUST)]);
    let write = |path: &str, text: &str| project.sample.write(path, text);
    write("rust/apart/build.rs", "fn main() {}\n");
    let names = "fn main() {\n    println!(\"cargo::rerun-if-changed=../notes\");\n}\n";
    write("rust/high/build.rs", names);
    write("rust/notes", "first");
    commit(project.root(), "build scripts");
    project.ran(
        &["run", "--only", "tests"],
        &["apart", "high", "high/tests/it", "low"],
    );
    for (path, fresh) in [
        ("high/tests/it.rs", &["high/tests/it"][..]),
        ("low/src/lib.rs", &["high", "high/tests/it", "low"]),
    ] {
        project.edit(path, "edited");
        project.ran(&CHANGED, fresh);
        commit(project.root(), path);
    }
    write("rust/notes", "edited");
    let plan = project.ran(&["plan", "--changed", "HEAD"], &[]);
    let reasons = target(&plan, "rust.unit")["reasons"].as_array();
    let kinds = reasons.into_iter().flatten().map(|reason| &reason["kind"]);
    assert_eq!(kinds.collect::<Vec<_>>(), ["owner"], "{plan:#}");
}

/// No dependency says that `apart` reads a source of `high`, but its build does.
#[test]
fn a_package_that_reads_a_source_of_another_runs_with_it() {
    let project = Project::new(MEMBERS, &[("rust", RUST)]);
    let names = "fn main() {\n    println!(\"cargo::rerun-if-changed=../high/tests/it.rs\");\n}\n";
    project.sample.write("rust/apart/build.rs", names);
    commit(project.root(), "a build script");
    let all = ["apart", "high", "high/tests/it", "low"];
    project.ran(&["run", "--only", "tests"], &all);
    project.edit("high/tests/it.rs", "edited");
    project.ran(&CHANGED, &all);
}

/// `front` tests `apart` and `high`, and `back` tests `low`. Both build with one call.
#[test]
fn boundaries_with_one_build_each_run_their_own_part_of_it() {
    let back = "language: rust\npaths: [rust/low/**, rust/Cargo.*]\n";
    let front = "language: rust\npaths: [rust/apart/**, rust/high/**]\nuses: [back]\n";
    let project = Project::new(MEMBERS, &[("back", back), ("front", front)]);
    project.edit("low/src/lib.rs", "edited");
    let both = project.ran(&CHANGED, &["high", "high/tests/it", "low"]);
    for name in ["back.unit", "front.unit"] {
        assert_eq!(built(&both, name), "group", "{both:#}");
    }
    assert_reused(&project.ran(&CHANGED, &[]), &["back.unit", "front.unit"]);
    commit(project.root(), "low");
    // One of them runs now, and the folder holds the build of both.
    project.edit("apart/src/lib.rs", "edited");
    let one = project.ran(&CHANGED, &["apart"]);
    assert_eq!(built(&one, "front.unit"), "group", "{one:#}");
    assert_reused(&project.ran(&CHANGED, &[]), &["front.unit"]);
}

/// Cargo does not know what a test opens. The config says that `front` reads the files of `back`, and
/// none of its packages is built from them, so an edit there runs each, also beside an edit whose
/// packages are known.
#[test]
fn a_source_that_counts_for_a_reason_unknown_to_cargo_runs_the_whole_list() {
    let back = "language: rust\npaths: [rust/apart/**, rust/Cargo.*]\n";
    let front = "language: rust\npaths: [rust/high/**, rust/low/**]\nuses: [back]\n";
    let project = Project::new(MEMBERS, &[("back", back), ("front", front)]);
    let front = ["high", "high/tests/it", "low"];
    project.edit("high/src/lib.rs", "edited");
    project.ran(&CHANGED, &front[..2]);
    project.edit("apart/src/lib.rs", "edited");
    project.ran(&CHANGED, &["apart", "high", "high/tests/it", "low"]);
}
