//! Rust cases that keep their result, because nothing that they opened changed.
#![cfg(target_os = "linux")]

use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{Sample, commit, document};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// One case for each shape of what a test can open. Each passes while `data` is as it is made.
const CASES: &str = r#"
use std::{fs, process::Command};
fn at(path: &str) -> String { format!("{}/../data/{path}", env!("CARGO_MANIFEST_DIR")) }
fn read(path: &str) -> String { fs::read_to_string(at(path)).unwrap() }
#[test] fn alone() {}
#[test] fn reads() { assert_ne!(read("read"), "bad") }
#[test] fn looks() { assert!(!fs::exists(at("missing")).unwrap()) }
#[test] fn lists() { assert_eq!(fs::read_dir(at("list")).unwrap().count(), 1) }
#[test] fn starts() {
    let out = Command::new("cat").arg(at("child")).output().unwrap();
    assert!(out.status.success() && out.stdout != b"bad");
}
#[test] fn writes() { fs::write(at("../made"), "x").unwrap() }
"#;

struct Project(Sample);

impl Project {
    fn new(config: &str) -> Self {
        let cache = if config.contains("[cache]") {
            ""
        } else {
            "[cache]\nreuse = \"opened\"\n"
        };
        Self::with(&format!("{config}\n{cache}"))
    }

    /// The same, without the setting that turns recording on unless `config` holds it.
    fn with(config: &str) -> Self {
        let sample = Sample::new();
        sample.write(
            "fastgate.toml",
            &format!("[target.t]\nrunner = \"rust\"\n{config}"),
        );
        sample.write(".gitignore", "/target\n/made\n");
        for name in ["read", "child", "list/one"] {
            sample.write(&format!("data/{name}"), "good");
        }
        write_workspace(sample.dir.path(), &[("app", "", CASES), ("other", "", "")]);
        generate_lockfile(sample.dir.path());
        commit(sample.dir.path(), "workspace");
        Self(sample)
    }

    fn data(&self, name: &str) -> PathBuf {
        self.0.dir.path().join("data").join(name)
    }

    fn draw(&self) -> PathBuf {
        self.0.home.path().join("draw")
    }

    fn command(&self, words: &[&str]) -> Command {
        let mut command = self.0.kept_command();
        command.env("FG_TEST_DRAW_SAMPLES", self.draw());
        command.env("FG_TEST_COLD_MEMORY_MIB", "2048");
        command.args(["run", "--json"]).args(words);
        command
    }

    /// The report of one run, which ends with `exit`.
    #[track_caller]
    fn report(&self, words: &[&str], exit: i32) -> Value {
        let out = self.command(words).output();
        let (report, ended) = document(&out.expect("the binary runs"));
        assert_eq!(ended, exit, "{report:#}");
        report
    }

    /// What the report says of the kept cases. All six cases have a result in each run.
    #[track_caller]
    fn run(&self, exit: i32) -> Value {
        let report = self.report(&[], exit);
        assert_eq!(report["targets"][0]["cases"]["selected"], 6, "{report:#}");
        report["targets"][0]["kept_cases"].clone()
    }

    /// Two runs, so every case that a record can hold has one. `note` is a file that no case opens.
    #[track_caller]
    fn recorded(&self) {
        let first = self.run(0);
        assert_eq!(first["cases"], 0, "{first}");
        assert_eq!(first["always"], 0, "{first}");
        self.0.write("note", "x");
        let second = self.run(0);
        assert_eq!(second["cases"], 5, "{second}");
        assert_eq!(second["always"], 1, "{second}");
    }
}

/// Whether the report gives `why` as a reason that a case ran.
fn says(kept: &Value, why: &str) -> bool {
    let ran = kept["ran"].as_array().expect("reasons");
    let mut reasons = ran.iter().filter_map(|row| row["why"].as_str());
    reasons.any(|reason| reason.contains(why))
}

#[test]
fn only_the_case_that_an_edit_reaches_runs_and_it_can_fail() {
    let project = Project::new("");
    project.recorded();
    let write = |name: &str, text: &str| std::fs::write(project.data(name), text).unwrap();
    for (name, text) in [
        ("read", "bad"),
        ("missing", ""),
        ("list/two", ""),
        ("child", "bad"),
    ] {
        let kept = project.data(name);
        let before = std::fs::read(&kept).ok();
        write(name, text);
        let red = project.run(1);
        assert_eq!(red["cases"], 4, "{name}: {red}");
        assert!(says(&red, "changed"), "{name}: {red}");
        // The edit undone, the older pass holds again.
        match before {
            Some(before) => std::fs::write(&kept, before).unwrap(),
            None => std::fs::remove_file(&kept).unwrap(),
        }
        project.0.write("note", name);
        let green = project.run(0);
        assert_eq!(green["cases"], 5, "{name}: {green}");
    }
}

#[test]
fn a_file_that_is_deleted_or_renamed_runs_the_case_that_read_it() {
    let project = Project::new("");
    project.recorded();
    let (read, away) = (project.data("read"), project.data("away"));
    std::fs::rename(&read, &away).unwrap();
    let kept = project.run(1);
    assert_eq!(kept["cases"], 4, "{kept}");
    std::fs::remove_file(&away).unwrap();
    assert_eq!(project.run(1)["cases"], 4);
}

#[test]
fn a_case_whose_program_changed_runs() {
    let project = Project::new("");
    project.recorded();
    let source = format!("{CASES}\n#[test] fn new() {{}}\n");
    project.0.write("app/src/lib.rs", &source);
    let report = project.report(&[], 0);
    let kept = &report["targets"][0]["kept_cases"];
    assert_eq!(kept["cases"], 0, "{kept}");
    assert!(says(kept, "its test program changed"), "{kept}");
}

#[test]
fn a_changed_run_keeps_what_a_whole_run_recorded() {
    let project = Project::new("");
    project.recorded();
    std::fs::write(project.data("read"), "new").unwrap();
    let report = project.report(&["--changed", "HEAD"], 0);
    let kept = &report["targets"][0]["kept_cases"];
    assert_eq!(kept["cases"], 4, "{report:#}");
    // And the other way round: the changed run recorded the new content.
    project.0.write("note", "y");
    assert_eq!(project.run(0)["cases"], 5);
}

#[test]
fn a_run_without_the_cache_or_with_whole_passes_alone_keeps_no_case() {
    let project = Project::new("");
    project.recorded();
    let report = project.report(&["--no-cache"], 0);
    assert!(report["targets"][0]["kept_cases"].is_null(), "{report:#}");

    let whole = Project::new("[cache]\nreuse = \"whole\"\n");
    for text in ["a", "b"] {
        whole.0.write("note", text);
        assert!(whole.run(0).is_null());
    }
}

#[test]
fn a_kept_result_that_is_checked_and_does_not_hold_ends_every_record() {
    let project = Project::new("");
    // No record holds the state of the machine, so nothing tells that this process ended.
    let mut beside = std::process::Command::new("sleep")
        .arg("600")
        .spawn()
        .unwrap();
    let hidden = format!(
        "{CASES}\n#[test] fn hidden() {{ assert!(fs::exists(\"/proc/{}/fd\").unwrap()) }}\n",
        beside.id()
    );
    project.0.write("app/src/lib.rs", &hidden);
    let kept = |report: &Value| report["targets"][0]["kept_cases"].clone();
    project.report(&[], 0);
    project.0.write("note", "x");
    let second = kept(&project.report(&[], 0));
    assert_eq!(second["cases"], 6, "{second}");
    beside.kill().unwrap();
    beside.wait().unwrap();
    std::fs::write(project.draw(), "").unwrap();
    project.0.write("note", "y");
    let report = project.report(&[], 1);
    let said = report["diagnostics"].to_string();
    assert!(said.contains("ran fresh to check its result"), "{report:#}");
    std::fs::remove_file(project.draw()).unwrap();
    project.0.write("note", "z");
    let after = kept(&project.report(&[], 1));
    assert_eq!(after["cases"], 0, "{after}");
}

#[test]
fn the_report_says_how_many_cases_were_reused_and_why_the_others_ran() {
    let project = Project::new("");
    project.recorded();
    std::fs::write(project.data("read"), "new").unwrap();
    let report = project.report(&[], 0);
    let target = &report["targets"][0];
    assert_eq!(
        target["kept_cases"],
        json!({"cases": 4, "always": 1, "off": null, "ran": [
            {"why": "`data/read` changed", "cases": 1},
            {"why": "it writes `made` in the checkout", "cases": 1},
        ]})
    );
    let why = target["cache"]["why"].as_str().unwrap();
    assert!(why.contains("4 cases kept their result"), "{why}");
}

#[test]
fn a_case_that_fails_only_under_the_recorder_passes_and_is_recorded_no_more() {
    let project = Project::new("");
    let odd = "fn alone_here() -> bool { fs::read_to_string(\"/proc/self/status\").unwrap()\
               .contains(\"NoNewPrivs:\\t0\") }\n\
               #[test] fn odd() { assert!(alone_here()) }\n\
               #[test] fn crashes() { if !alone_here() { std::process::abort() } }";
    project
        .0
        .write("app/src/lib.rs", &format!("{CASES}\n{odd}\n"));
    let report = |text: &str| {
        project.0.write("note", text);
        project.report(&[], 0)["targets"][0].clone()
    };
    let kept = |text: &str| report(text)["kept_cases"].clone();
    let target = report("a");
    assert!(!says(&target["kept_cases"], "it fails while"), "{target}");
    let log = fs::read_to_string(target["log"].as_str().unwrap()).unwrap();
    assert!(log.contains("nothing recorded it"), "{log}");
    let second = kept("b");
    assert_eq!(
        (&second["cases"], &second["always"]),
        (&5.into(), &3.into())
    );
    assert!(says(&second, "it fails while"), "{second}");
}

/// The machine kills a case for its memory, and a second try would meet the same end.
#[test]
fn a_case_that_something_killed_does_not_run_again() {
    let project = Project::new("");
    let dies = "#[test] fn dies() { let mut tries = fs::OpenOptions::new().append(true)\
                .create(true).open(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../.git/tries\")).unwrap();\
                std::io::Write::write_all(&mut tries, b\"x\").unwrap();\
                let me = std::process::id().to_string();\
                std::process::Command::new(\"kill\").args([\"-9\", &me]).status().unwrap(); }";
    project
        .0
        .write("app/src/lib.rs", &format!("{CASES}\n{dies}\n"));
    project.report(&["--no-fail-fast"], 3);
    let tries = project.0.dir.path().join(".git/tries");
    assert_eq!(fs::read_to_string(tries).unwrap(), "x");
}

/// A process can have one such recorder above it, so fastgate under another one has none.
#[test]
fn a_kernel_that_refuses_the_recorder_turns_it_off_and_every_case_runs() {
    let project = Project::new("");
    let outer = fastgate_opens::Recorder::start().unwrap();
    for text in ["a", "b"] {
        project.0.write("note", text);
        let mut command = project.command(&[]);
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let scope = fastgate_opens::Scope::new(project.0.dir.path(), project.0.home.path(), []);
        let child = outer.spawn(command, scope).unwrap();
        let (report, exit) = document(&child.wait_with_output().unwrap());
        assert_eq!(exit, 0, "{report:#}");
        let kept = &report["targets"][0]["kept_cases"];
        assert_eq!(kept["cases"], 0, "{kept}");
        let off = kept["off"].as_str().unwrap_or_default();
        assert!(off.contains("does not let fastgate see"), "{kept}");
        let _ = outer.take();
    }
}

/// Recording is a trial that a project turns on, so by default every case runs and nothing is
/// recorded.
#[test]
fn by_default_nothing_is_recorded_and_every_case_runs() {
    let project = Project::with("");
    for text in ["", "x", "y"] {
        if !text.is_empty() {
            project.0.write("note", text);
        }
        assert!(project.run(0).is_null(), "a case was kept");
    }
    assert!(no_record(project.0.home.path()), "a record was written");
}

/// Whether no record of opened files lies anywhere below `home`.
fn no_record(home: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(home) else {
        return true;
    };
    entries.flatten().all(|entry| {
        let path = entry.path();
        if path.is_dir() {
            return no_record(&path);
        }
        // A record of opened files is the only stored file that holds both of these keys.
        let text = String::from_utf8_lossy(&std::fs::read(&path).unwrap_or_default()).into_owned();
        !(text.contains("\"things\":") && text.contains("\"groups\":"))
    })
}
