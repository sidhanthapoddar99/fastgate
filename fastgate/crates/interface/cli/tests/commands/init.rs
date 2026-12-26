//! `fastgate init` as a person runs it: what it writes, what it refuses, and what the other
//! commands say before and after it. How each manifest is read is tested beside the code.

mod works;

use crate::common::{Sample, code, conforms, git, stderr, stdout, write};
use fastgate_base::config_files::PROJECT;
use rustix::fs::{CWD, Mode, mkfifoat};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::Stdio;

const WEB: &str = r#"{"packageManager": "pnpm@11.0.0", "scripts": {"test": "touch ran && mocha"}}"#;

/// A repository with a Go module at its root and a web app, and no config.
fn shop() -> Sample {
    let sample = fresh();
    let root = sample.dir.path();
    write(root, "go.mod", "module example.com/shop\n\ngo 1.27\n");
    write(root, "shop_test.go", "package shop\n");
    write(root, "web/ui/package.json", WEB);
    write(root, "Game/ProjectSettings/ProjectVersion.txt", "6000.1\n");
    write(root, "testdata/go.mod", "module data\n");
    sample
}

fn fresh() -> Sample {
    let sample = Sample::new();
    without_config(&sample);
    sample
}

/// Takes away the config that every fixture starts with.
fn without_config(sample: &Sample) {
    let _ = fs::remove_dir_all(sample.dir.path().join(".fastgate"));
}

fn config(sample: &Sample) -> Option<String> {
    fs::read_to_string(sample.dir.path().join(PROJECT)).ok()
}

fn written() -> String {
    let oldest = fastgate_workspace::config::OLDEST_CONFIG;
    format!(
        "\
# The settings of the whole project. Each part of the code has a file of its own in boundaries/.
# `fastgate check` measures them.
#
# Not covered: Game: a Unity project; a `custom` check can hold its batch-mode line.

min-version: {oldest}
gate:
  without: [lint, typecheck]  # no check runs for it yet. Remove the word when you add one
"
    )
}

const GO: &str = "paths: [\"*\", Game/**]\nlanguage: go\n";
const JS: &str = "\
paths: [web/ui/**]
language: javascript

custom:
  test:
    type: test
    root: web/ui
    run: [pnpm, run, test]
    reads: []  # more files that the tests read, outside of paths
";
const GO_FILE: &str = ".fastgate/boundaries/go.yaml";
const JS_FILE: &str = ".fastgate/boundaries/web-ui.yaml";

fn held(sample: &Sample, file: &str) -> String {
    fs::read_to_string(sample.dir.path().join(file)).unwrap_or_default()
}

#[test]
fn init_writes_the_smallest_config_and_checks_it_clean() {
    let sample = shop();
    let out = sample.run(&["init"]);
    assert_eq!(code(&out), 0, "{}{}", stdout(&out), stderr(&out));
    assert_eq!(config(&sample), Some(written()));
    assert_eq!(held(&sample, GO_FILE), GO);
    assert_eq!(held(&sample, JS_FILE), JS);
    let said = stdout(&out);
    for line in [
        "  go from go.mod",
        "left out: Game: a Unity project; a `custom` check can hold its batch-mode line",
        "check: no errors",
        "Wrote .fastgate/.gitignore",
        "Wrote .fastgate/boundaries/go.yaml",
        "Wrote .fastgate/boundaries/web-ui.yaml",
        "next: git add .fastgate",
        "next: fastgate run",
    ] {
        assert!(
            said.lines().any(|found| found == line),
            "{line:?} in {said}"
        );
    }
    assert!(
        !sample.dir.path().join("web/ui/ran").exists(),
        "init only reads"
    );

    // Once everything is added, `check` has nothing to add either.
    git(sample.dir.path(), &["add", "-A"]);
    let (doc, out) = sample.json(&["check"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    assert_eq!(doc["diagnostics"], json!([]));
    assert!(
        !doc["hints"].to_string().contains("no boundary covers"),
        "{doc:#}"
    );
}

#[test]
fn the_document_holds_what_was_left_out() {
    let sample = shop();
    let (doc, out) = sample.json(&["init"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    conforms(&sample, &["init"], &doc);
    let found = json!([
        {"name": "go", "source": "go.mod", "language": "go"},
        {"name": "web-ui", "source": "web/ui/package.json", "language": "javascript"},
    ]);
    assert_eq!(doc["found"], found);
    assert_eq!(doc["left_out"][0]["at"], "Game");
    assert_eq!(doc["config"], written());
    let files = json!([{"path": GO_FILE, "text": GO}, {"path": JS_FILE, "text": JS}]);
    assert_eq!(doc["boundaries"], files);
    assert!(doc["path"].as_str().unwrap().ends_with(PROJECT));
    assert_eq!(
        (&doc["kept"], &doc["folder"]),
        (&json!(false), &json!([IGNORE, GO_FILE, JS_FILE]))
    );
}

#[test]
fn print_shows_the_same_text_and_writes_no_file() {
    let sample = shop();
    let out = sample.run(&["init", "--print"]);
    let files = [(IGNORE, "local/\n"), (GO_FILE, GO), (JS_FILE, JS)];
    let mut shown = format!("# ===== {PROJECT} =====\n{}", written());
    for (path, text) in files {
        shown.push_str(&format!("\n# ===== {path} =====\n{text}"));
    }
    assert_eq!((code(&out), stdout(&out)), (0, shown));
    assert_eq!(config(&sample), None);
    assert!(!sample.dir.path().join(".fastgate").exists());
    let (doc, _) = sample.json(&["init", "--print"]);
    conforms(&sample, &["init"], &doc);
    assert_eq!(
        (&doc["path"], &doc["config"]),
        (&Value::Null, &json!(written()))
    );
}

const IGNORE: &str = ".fastgate/.gitignore";

/// A project that lacks only the folder's own file gets it, and one that has everything is refused.
#[test]
fn init_adds_what_the_folder_lacks_and_never_replaces_a_file() {
    let sample = fresh();
    sample.write(PROJECT, "strict: true\n");
    let print = stdout(&sample.run(&["init", "--print"]));
    assert!(
        print.is_empty() || print.contains("exists and stays as it is"),
        "{print}"
    );
    assert_eq!(held(&sample, IGNORE), "");

    sample.write(IGNORE, "mine\n");
    let out = sample.run(&["init"]);
    assert_eq!(code(&out), 2);
    assert!(stderr(&out).contains("already exists"));
    assert_eq!(held(&sample, IGNORE), "mine\n");

    fs::remove_file(sample.dir.path().join(IGNORE)).unwrap();
    let (doc, out) = sample.json(&["init"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    conforms(&sample, &["init"], &doc);
    assert_eq!((&doc["path"], &doc["kept"]), (&Value::Null, &json!(true)));
    assert_eq!(doc["folder"], json!([IGNORE]));

    fs::remove_file(sample.dir.path().join(IGNORE)).unwrap();
    let out = sample.run(&["init"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let said = stdout(&out);
    assert!(
        said.contains(".fastgate/fastgate.yaml is there already and stays as it was"),
        "{said}"
    );
    assert!(said.contains("Wrote .fastgate/.gitignore"), "{said}");
    assert_eq!(config(&sample).as_deref(), Some("strict: true\n"));
}

/// The folder that `init` makes keeps one person's files out of Git, and `check` is silent.
#[test]
fn what_init_makes_ignores_the_private_folder() {
    let sample = shop();
    assert_eq!(code(&sample.run(&["init"])), 0);
    sample.write(
        ".fastgate/local/fastgate.yaml",
        "checks: { case-limit: 9s }\n",
    );
    git(sample.dir.path(), &["add", "-A"]);
    let warned = |doc: &Value| doc["diagnostics"].to_string().contains("FG2026");
    let (doc, out) = sample.json(&["check"]);
    assert_eq!(
        (code(&out), &doc["diagnostics"]),
        (0, &json!([])),
        "{doc:#}"
    );

    fs::remove_file(sample.dir.path().join(IGNORE)).unwrap();
    let (doc, _) = sample.json(&["check"]);
    assert!(
        warned(&doc) && doc.to_string().contains("does not ignore"),
        "{doc:#}"
    );
    git(sample.dir.path(), &["add", "-A"]);
    let (doc, _) = sample.json(&["check"]);
    assert!(
        warned(&doc)
            && doc
                .to_string()
                .contains("Git tracks .fastgate/local/fastgate.yaml"),
        "{doc:#}"
    );
}

#[test]
fn two_init_invocations_allow_exactly_one_writer() {
    let sample = shop();
    let spawn = || {
        let mut command = sample.command();
        command
            .arg("init")
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command.spawn().unwrap()
    };
    let (one, two) = (spawn(), spawn());
    let mut codes = [one, two].map(|child| code(&child.wait_with_output().unwrap()));
    codes.sort_unstable();
    assert_eq!(codes, [0, 2]);
    assert_eq!(config(&sample), Some(written()));
}

/// A boundary's file that is there without its `fastgate.yaml` is somebody's work, so init leaves
/// it and writes nothing.
#[test]
fn init_refuses_a_folder_that_has_a_boundary_already() {
    let sample = shop();
    sample.write(GO_FILE, "paths: [mine/**]\n");
    let out = sample.run(&["init"]);
    assert_eq!(code(&out), 2);
    let said = stderr(&out);
    assert!(said.contains("go.yaml already exists"), "{said}");
    assert_eq!(config(&sample), None);
    assert_eq!(held(&sample, GO_FILE), "paths: [mine/**]\n");
}

/// The project's own folder, there before init, empty or with a file Git tracks, is fastgate's
/// config and no project folder, so no boundary has it.
#[test]
fn init_gives_the_project_folder_to_no_boundary_whatever_it_holds() {
    for tracked in [false, true] {
        let sample = shop();
        fs::create_dir_all(sample.dir.path().join(".fastgate/scripts")).unwrap();
        if tracked {
            sample.write(".fastgate/scripts/notes.txt", "Notes on the Go code.\n");
            git(sample.dir.path(), &["add", "-A"]);
        }
        let out = sample.run(&["init"]);
        assert_eq!(code(&out), 0, "{tracked}: {}", stderr(&out));
        assert_eq!(config(&sample), Some(written()), "{tracked}");
    }
}

#[test]
fn nothing_certain_writes_nothing_and_lists_why() {
    let sample = fresh();
    let root = sample.dir.path();
    write(root, "pyproject.toml", "[project]\nname = 'tools'\n");
    write(root, "package.json", "{bad");
    let out = sample.run(&["init"]);
    assert_eq!(code(&out), 2);
    assert!(
        stderr(&out).contains("package.json: is not valid JSON"),
        "{}",
        stderr(&out)
    );
    assert_eq!(config(&sample), None);
    let (doc, _) = sample.json(&["init"]);
    conforms(&sample, &["init"], &doc);
    assert_eq!(doc["left_out"][0]["at"], "package.json");
}

#[test]
fn init_never_reads_a_manifest_that_is_no_plain_file() {
    let big = format!("{{}}{}", " ".repeat(8 << 20));
    type Make<'a> = &'a dyn Fn(&Path);
    let cases: [(Make, &str); 3] = [
        (
            &|at| std::os::unix::fs::symlink("real.json", at).unwrap(),
            "manifest is not a regular file",
        ),
        (
            &|at| fs::write(at, &big).unwrap(),
            "manifest exceeds the size limit",
        ),
        (
            &|at| fs::write(at, b"{\"name\": \"\xff\"}").unwrap(),
            "stream did not contain valid UTF-8",
        ),
    ];
    for (make, why) in cases {
        let sample = fresh();
        let root = sample.dir.path();
        write(root, "real.json", WEB);
        make(&root.join("package.json"));
        let out = sample.run(&["init"]);
        assert_eq!(code(&out), 2, "{why}: {}", stdout(&out));
        assert!(stderr(&out).contains(why), "{}", stderr(&out));
        assert_eq!(config(&sample), None);
    }
    // Git lists neither a pipe nor what lies behind a linked folder, so `init` never opens them.
    let (sample, outside) = (fresh(), tempfile::tempdir().unwrap());
    let root = sample.dir.path();
    write(outside.path(), "package.json", WEB);
    std::os::unix::fs::symlink(outside.path(), root.join("linked")).unwrap();
    mkfifoat(CWD, root.join("package.json"), Mode::RUSR | Mode::WUSR).unwrap();
    let (doc, out) = sample.json(&["init"]);
    assert_eq!((code(&out), &doc["left_out"]), (2, &json!([])), "{doc:#}");
}

#[test]
fn without_a_config_a_run_names_the_projects_and_writes_nothing() {
    let sample = shop();
    for command in [["run"], ["check"], ["plan"]] {
        let out = sample.run(&command);
        let said = stderr(&out);
        assert_eq!(code(&out), 2, "{said}");
        assert!(said.contains("FG2043"), "{said}");
        assert!(
            said.contains("found here: go (go.mod), web-ui (web/ui/package.json)"),
            "{said}"
        );
        assert!(
            said.contains("writes the config; add `--print` to look first"),
            "{said}"
        );
        assert!(said.contains("hint: run fastgate init\n"), "{said}");
    }
    let below = sample.run_in(&sample.dir.path().join("web/ui"), &["run"], &[]);
    assert!(
        stderr(&below).contains("`fastgate init` in /"),
        "{}",
        stderr(&below)
    );
    assert_eq!(config(&sample), None);

    let empty = fresh();
    let said = stderr(&empty.run(&["run"]));
    assert!(
        said.contains("FG2043") && said.contains("fastgate init`"),
        "{said}"
    );
}

#[test]
fn check_names_a_module_that_came_after_the_config() {
    let sample = shop();
    let root = sample.dir.path();
    assert_eq!(code(&sample.run(&["init"])), 0);
    write(root, "tools/lint/go.mod", "module example.com/lint\n");
    write(root, "tools/lint/a_test.go", "package lint\n");
    write(root, "api/pytest.ini", "[pytest]\n");
    write(root, "api/test_a.py", "\n");
    git(root, &["add", "-A"]);
    let (doc, _) = sample.json(&["check"]);
    let hints = doc["hints"].to_string();
    assert!(
        hints.contains("`api/pytest.ini` has tests and no boundary covers them"),
        "{hints}"
    );
    // The Go boundary at the root is taken to speak for the module below it.
    assert!(!hints.contains("tools/lint"), "{hints}");
}

/// A nested project splits the Jest boundary's paths. Its testRegex gives no glob and there
/// is no tsconfig. Exercise the generated files together, through the public reader.
fn all_languages() -> Sample {
    let sample = fresh();
    for (path, text) in [
        ("package.json", r#"{"scripts":{"test":"jest"}}"#),
        (
            "jest.config.js",
            r#"module.exports = {roots: ['./tests'], testRegex: '\\.test\\.ts$'};"#,
        ),
        ("tests/unit.test.ts", ""),
        ("web/package.json", r#"{"scripts":{"test":"vitest"}}"#),
        ("web/unit.test.js", ""),
        ("cli/package.json", r#"{"scripts":{"test":"bun test"}}"#),
        ("cli/unit.test.js", ""),
        (
            "native/Cargo.toml",
            "[package]\nname = 'native'\nversion = '0.1.0'\n",
        ),
        ("native/src/lib.rs", "#[test]\nfn ok() {}\n"),
        ("server/go.mod", "module example.test/server\n\ngo 1.24\n"),
        ("server/unit_test.go", "package server\n"),
        ("tools/pytest.ini", "[pytest]\n"),
        ("tools/test_example.py", "def test_ok(): pass\n"),
        ("lib/CMakeLists.txt", "project(lib)\nenable_testing()\n"),
        (
            "app/App.slnx",
            r#"<Solution><Project Path="Tests.csproj" /></Solution>"#,
        ),
        (
            "app/Tests.csproj",
            "<Project><IsTestProject>true</IsTestProject></Project>",
        ),
    ] {
        sample.write(path, text);
    }
    sample
}

#[test]
fn every_language_starts_with_a_config_this_release_reads() {
    use fastgate_workspace::config::form::keys::words::Language;

    let sample = all_languages();
    let (init, out) = sample.json(&["init"]);
    assert_eq!(code(&out), 0, "{init:#}");
    let parts = init["found"].as_array().unwrap();
    for language in Language::ALL {
        assert!(
            parts.iter().any(|p| p["language"] == language.word()),
            "{init:#}"
        );
    }
    let (check, out) = sample.json(&["check"]);
    assert_eq!(code(&out), 0, "{check:#}");
    let versions = &check["versions"];
    assert_eq!(versions["written_for"], versions["reads_from"], "{check:#}");
    let plain = sample.run(&["check"]);
    assert_eq!(code(&plain), 0, "{}", stderr(&plain));
    assert!(
        !stdout(&plain).contains("reads configs from"),
        "{}",
        stdout(&plain)
    );
}
