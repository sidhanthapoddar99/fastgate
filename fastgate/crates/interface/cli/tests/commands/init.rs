//! `fastgate init` as a person runs it: what it writes, what it refuses, and what the other
//! commands say before and after it. How each manifest is read is tested beside the code.

use crate::common::{Sample, code, conforms, git, stderr, stdout, write};
use fastgate_workspace::config::PROJECT_FILE;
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
    fs::remove_file(sample.dir.path().join(PROJECT_FILE)).unwrap();
    sample
}

fn config(sample: &Sample) -> Option<String> {
    fs::read_to_string(sample.dir.path().join(PROJECT_FILE)).ok()
}

const WRITTEN: &str =
    "# Written by `fastgate init`. Paths are relative to this file. `fastgate check` measures it.

# Settings every boundary inherits. Docs such as Markdown, docs/ and README do not count as inputs.
[boundaries]
docs = \"exclude\"

[boundary.scope-go]
paths = [\"*\", \"Game/**\"]

[boundary.scope-js-web-ui]
paths = [\"web/ui/**\"]

[target.go]
boundary = \"scope-go\"
runner = \"go\"

[target.js-web-ui]
boundary = \"scope-js-web-ui\"
runner = \"command\"
cwd = \"web/ui\"
command = [\"pnpm\", \"run\", \"test\"]

# Not covered: Game: a Unity project; a `command` target can hold its batch-mode line.
";

#[test]
fn init_writes_the_smallest_config_and_checks_it_clean() {
    let sample = shop();
    let out = sample.run(&["init"]);
    assert_eq!(code(&out), 0, "{}{}", stdout(&out), stderr(&out));
    assert_eq!(config(&sample).as_deref(), Some(WRITTEN));
    let said = stdout(&out);
    for line in [
        "  go from go.mod",
        "left out: Game: a Unity project; a `command` target can hold its batch-mode line",
        "check: no errors",
        "Wrote .fastgate/.gitignore",
        "Wrote .fastgate/targets/example.toml",
        "next: git add fastgate.toml .fastgate",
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
        !doc["hints"].to_string().contains("no target covers"),
        "{doc:#}"
    );
}

#[test]
fn the_document_holds_what_was_left_out() {
    let sample = shop();
    let (doc, out) = sample.json(&["init"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    conforms(&sample, &["init"], &doc);
    assert_eq!(doc["targets"], json!(["go", "js-web-ui"]));
    assert_eq!(doc["left_out"][0]["at"], "Game");
    assert_eq!(doc["config"], WRITTEN);
    assert!(doc["path"].as_str().unwrap().ends_with(PROJECT_FILE));
    assert_eq!(
        (&doc["kept"], &doc["folder"]),
        (&json!(false), &json!(FOLDER))
    );
}

#[test]
fn print_shows_the_same_text_and_writes_no_file() {
    let sample = shop();
    let out = sample.run(&["init", "--print"]);
    let more =
        "\n# `fastgate init` makes .fastgate/.gitignore and .fastgate/targets/example.toml too.\n";
    assert_eq!((code(&out), stdout(&out)), (0, format!("{WRITTEN}{more}")));
    assert_eq!(config(&sample), None);
    assert!(!sample.dir.path().join(".fastgate").exists());
    let (doc, _) = sample.json(&["init", "--print"]);
    conforms(&sample, &["init"], &doc);
    assert_eq!(
        (&doc["path"], &doc["config"]),
        (&Value::Null, &json!(WRITTEN))
    );
}

const FOLDER: [&str; 2] = [".fastgate/.gitignore", ".fastgate/targets/example.toml"];

/// A project from before the folder gets it, and one that has everything is refused as ever.
#[test]
fn init_adds_the_folder_to_a_project_and_never_replaces_a_file() {
    let sample = Sample::new();
    let before = config(&sample);
    let out = sample.run(&["init", "--print"]);
    let print = stdout(&out);
    assert!(
        print.is_empty() || print.contains("exists and stays as it is"),
        "{print}"
    );
    assert!(!sample.dir.path().join(".fastgate").exists());

    sample.write(".fastgate/.gitignore", "mine\n");
    let (doc, out) = sample.json(&["init"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    conforms(&sample, &["init"], &doc);
    assert_eq!((&doc["path"], &doc["kept"]), (&Value::Null, &json!(true)));
    assert_eq!(doc["folder"], json!([FOLDER[1]]));
    assert_eq!(config(&sample), before);
    let ignore = sample.dir.path().join(FOLDER[0]);
    assert_eq!(fs::read_to_string(&ignore).unwrap(), "mine\n");

    let out = sample.run(&["init"]);
    assert_eq!(code(&out), 2);
    assert!(stderr(&out).contains("already exists"));
    assert_eq!(config(&sample), before);

    fs::remove_file(ignore).unwrap();
    let out = sample.run(&["init"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let said = stdout(&out);
    assert!(
        said.contains("fastgate.toml is there already and stays as it was"),
        "{said}"
    );
    assert!(said.contains("Wrote .fastgate/.gitignore"), "{said}");
}

/// The folder that `init` makes keeps one person's files out of Git, and `check` is silent.
#[test]
fn what_init_makes_ignores_the_private_folder() {
    let sample = shop();
    assert_eq!(code(&sample.run(&["init"])), 0);
    sample.write(".fastgate/local/me.toml", "[test]\nbudget = '9s'\n");
    git(sample.dir.path(), &["add", "-A"]);
    let warned = |doc: &Value| doc["diagnostics"].to_string().contains("FG2026");
    let (doc, out) = sample.json(&["check"]);
    assert_eq!(
        (code(&out), &doc["diagnostics"]),
        (0, &json!([])),
        "{doc:#}"
    );

    fs::remove_file(sample.dir.path().join(FOLDER[0])).unwrap();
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
                .contains("Git tracks .fastgate/local/me.toml"),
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
    assert_eq!(config(&sample).as_deref(), Some(WRITTEN));
}

/// The project's own folder, there before init, empty or with a file Git tracks, is fastgate's
/// config and no project folder, so no lane names it.
#[test]
fn init_gives_the_project_folder_no_lane_whatever_it_holds() {
    for tracked in [false, true] {
        let sample = shop();
        fs::create_dir_all(sample.dir.path().join(".fastgate/targets")).unwrap();
        if tracked {
            sample.write(
                ".fastgate/boundaries/scope-go/settings",
                "# Notes on the Go lane.\n",
            );
            git(sample.dir.path(), &["add", "-A"]);
        }
        let out = sample.run(&["init"]);
        assert_eq!(code(&out), 0, "{tracked}: {}", stderr(&out));
        assert_eq!(config(&sample).as_deref(), Some(WRITTEN), "{tracked}");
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
            said.contains("found here: go (go.mod), js-web-ui (web/ui/package.json)"),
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
        hints.contains("`api/pytest.ini` has tests and no target covers it"),
        "{hints}"
    );
    // The Go target at the root is taken to speak for the module below it.
    assert!(!hints.contains("tools/lint"), "{hints}");
}
