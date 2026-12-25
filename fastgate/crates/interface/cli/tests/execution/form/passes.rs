//! What an edit of the config does to the passes that are there: a test that no pass answers runs,
//! and a value that changes no result asks for nothing.

use super::{Project, lock, package};
use std::collections::BTreeSet;
use std::path::Path;

const APP: &str = ".fastgate/boundaries/app.yaml";

/// Each test notes its name. One is ignored, and one needs a feature.
const LIB: &str = "#[cfg(test)]
mod tests {
    fn note(name: &str) {
        use std::io::Write;
        let log = std::fs::OpenOptions::new().create(true).append(true).open(\"NOTES/log\");
        log.unwrap().write_all(format!(\"{name}\\n\").as_bytes()).unwrap();
    }
    #[test]
    fn one() { note(\"one\") }
    #[test]
    fn two() { note(\"two\") }
    #[test]
    #[ignore]
    fn slow() { note(\"slow\") }
    #[cfg(feature = \"extra\")]
    #[test]
    fn extra() { note(\"extra\") }
}
";

fn boundary(tests: &str) -> String {
    format!(
        "language: rust\npaths: [app/**]\nlint: false\nformat: false\ntypecheck: false\n\
         case-limit: 2m\ntest: {tests}\n"
    )
}

fn project() -> Project {
    let manifest = package("app") + "[features]\nextra = []\n";
    Project::new(&[
        ("app/Cargo.toml", &manifest),
        ("app/Cargo.lock", &lock("app")),
        ("app/src/lib.rs", LIB),
        (".fastgate/fastgate.yaml", ""),
        (APP, &boundary("{ unit: {} }")),
        (
            ".fastgate/boundaries/data.yaml",
            "paths: [data/**]\ncustom:\n  look: { type: test, run: [sh, -c, echo look >> NOTES/log], reads: [] }\n",
        ),
        ("data/a", "a"),
    ])
}

/// The tests that ran.
#[track_caller]
fn ran(project: &Project, words: &[&str], what: &str) -> BTreeSet<String> {
    let (report, exit) = project.ask(words);
    assert_eq!(exit, 0, "{what}: {report:#}");
    project.noted().into_iter().collect()
}

fn set(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|name| (*name).to_owned()).collect()
}

/// Each line of a group of Rust tests after the one before it, so a line that no pass counts would
/// leave a test without a run.
#[test]
fn a_changed_line_runs_every_test_that_no_pass_answers() {
    let project = project();
    let both = &["one", "two"][..];
    for (tests, expected) in [
        ("{ unit: { only: [one] } }", &["one"][..]),
        ("{ unit: { only: [one, two] } }", both),
        ("{ unit: { except: [one] } }", &["two"]),
        ("{ unit: {} }", both),
        ("{ unit: { ignored: only } }", &["slow"]),
        ("{ unit: { features: [extra] } }", &["extra", "one", "two"]),
        ("{ unit: { env: { A: b } } }", both),
        ("{ unit: { env: { A: '{a}' }, args: { a: b } } }", &[]),
        ("{ unit: { env: { A: '{a}' }, args: { a: c } } }", both),
        ("{ unit: { request: { PORT: port } } }", both),
        ("{ unit: { build-type: release } }", both),
        ("{ unit: { wrap: [env] } }", both),
        ("{ unit: { flags: [--test] } }", both),
        ("{ unit: { reads: [data/a] } }", both),
        (
            "{ unit: { reads: [data/a], after: [data.look], limit: 9m, reuse: whole } }",
            &[],
        ),
        ("{ unit: { reuse: false } }", both),
        ("{ other: {} }", both),
        ("{ unit: {} }", &[]),
    ] {
        project.write(APP, &boundary(tests));
        project.commit(tests);
        let name = if tests.contains("other") {
            "app.other"
        } else {
            "app.unit"
        };
        assert_eq!(
            ran(&project, &["run", name], tests),
            set(expected),
            "{tests}"
        );
    }
    // Without the group nothing is left to run, and with it the passes are still there.
    project.write(APP, &boundary("false"));
    project.commit("no tests");
    let (report, exit) = project.ask(&["run", "app.unit"]);
    assert_ne!(exit, 0, "{report:#}");
    project.write(APP, &boundary("{ unit: {} }"));
    project.commit("and back");
    assert_eq!(ran(&project, &["run", "app.unit"], "back"), set(&[]));
}

/// A new file with the same text is no change, and neither is a comment. Only a value ends a pass,
/// and only those of the checks that use it.
#[test]
fn the_files_of_the_home_count_by_their_values_alone() {
    let project = project();
    let home = project.sample.home.path().join("fastgate");
    std::fs::create_dir_all(home.join("languages")).expect("a folder");
    let _ = std::fs::remove_file(home.join("fastgate.toml"));
    let write = |name: &str, text: &str| {
        // Another file each time, as an editor writes it.
        let (file, new) = (home.join(name), home.join("new"));
        std::fs::write(&new, text).expect("written");
        std::fs::rename(&new, &file).expect("moved");
    };
    let (main, rust) = ("fastgate.yaml", "languages/rust.yaml");
    let reserve = "reserve: { disk-floor: 0KiB }\n";
    let folder = |name: &str| {
        let folder = home.parent().map_or(Path::new("."), |home| home).join(name);
        format!("target-dir: {}\n", folder.display())
    };
    let words = ["run", "app.unit", "data.look"];
    write(main, reserve);
    write(rust, &folder("one"));
    assert_eq!(ran(&project, &words, "first"), set(&["look", "one", "two"]));
    for (what, file, text, expected) in [
        ("the same text", main, reserve.to_owned(), &[][..]),
        ("the same text", rust, folder("one"), &[]),
        ("a comment", main, format!("# a word\n{reserve}"), &[]),
        (
            "a comment",
            rust,
            format!("# a word\n{}", folder("one")),
            &[],
        ),
        (
            "a limit",
            main,
            format!("{reserve}checks: {{ limit: 9m }}\n"),
            &[],
        ),
        ("a build folder", rust, folder("two"), &["one", "two"]),
    ] {
        write(file, &text);
        assert_eq!(
            ran(&project, &words, what),
            set(expected),
            "{what} in {file}"
        );
    }
}

/// Its commands name the file, so without `writes` it would count as something that they read, and
/// the start would change it.
#[test]
fn a_file_that_a_service_writes_is_no_input_of_it() {
    let service = "services:\n  store:\n    run: [sh, tools/start.sh, target/state]\n    \
                   writes: [target/state]\n    cleanup: [rm, -f, target/state]\n    reads: []\n";
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/resources/data.yaml", service),
        (
            ".fastgate/boundaries/app.yaml",
            "paths: [app/**]\ncustom:\n  look: { type: test, run: [sh, -c, echo look >> NOTES/log], \
             reads: [], resources: [data.store] }\n",
        ),
        ("app/a", "a"),
        ("tools/start.sh", "mkdir -p target\ndate +%s%N > \"$1\"\n"),
    ]);
    assert_eq!(ran(&project, &["run"], "first"), set(&["look"]));
    assert_eq!(ran(&project, &["run"], "again"), set(&[]));
}
