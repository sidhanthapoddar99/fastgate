//! A step that runs before a Rust or a Go target may read any file, and nothing watches it. One
//! that names no `inputs` makes every ignored file count, beyond the target's packages too. A
//! change to one costs the target its pass and never its run, whether one target needs the step or
//! two share it.

use crate::common::{Sample, commit, document, fixture, go_seed, target, write, write_project};
use serde_json::Value;
use std::path::Path;

const RUST: &str = "runner = 'rust'\nlib = true\nmanifest = 'app/Cargo.toml'\n";
const GO: &str =
    "runner = 'go'\ncwd = 'app'\nenv = { GOENV = 'off', GOFLAGS = '', GOTOOLCHAIN = 'local' }\n";
const NAMED: &str = "inputs = ['prepare.sh']\n";

struct Stepped {
    kind: &'static str,
    sample: Sample,
    targets: &'static [&'static str],
}

/// Commits a config with the step `s`, which has the lines `more`, and `targets`, which have `each`.
fn configure(dir: &Path, more: &str, targets: &[&str], each: &str) {
    let mut config = format!("[step.s]\ncommand = ['sh', 'prepare.sh']\n{more}");
    config.push_str("[boundary.code]\npaths = ['app/**']\n");
    for name in targets {
        config.push_str(&format!("[target.{name}]\nboundary = 'code'\n{each}"));
    }
    write_project(dir.join("fastgate.toml"), &config).expect("a config");
    commit(dir, "a step before the tests");
}

impl Stepped {
    /// `targets` in the language that `kind` configures, whose step runs `body` and has the lines
    /// `more`. Git ignores `data/`, which lies beside the package `app`.
    fn new(kind: &'static str, targets: &'static [&'static str], more: &str, body: &str) -> Self {
        let go = kind == GO;
        let sample = if go { go_seed::sample() } else { Sample::new() };
        let dir = sample.dir.path();
        if go {
            write(dir, "app/go.mod", "module example.test/m\n\ngo 1.24\n");
            let test = "package app\nimport \"testing\"\nfunc TestIt(t *testing.T) {}\n";
            write(dir, "app/app_test.go", test);
        } else {
            let package = "[package]\nname = 'app'\nversion = '0.1.0'\nedition = '2024'\n";
            write(dir, "app/Cargo.toml", package);
            write(dir, "app/src/lib.rs", "#[test]\nfn it() {}\n");
            fixture::lock(&dir.join("app"), "app");
        }
        write(dir, ".gitignore", "/app/target\n/data/\n/node_modules/\n");
        write(dir, "data/local.in", "one\n");
        write(dir, "prepare.sh", body);
        configure(dir, more, targets, &format!("needs = ['s']\n{kind}"));
        if go {
            go_seed::fill_project(&sample);
        }
        Self {
            kind,
            sample,
            targets,
        }
    }

    /// The report of one run of `targets` and its exit.
    fn run(&self, targets: &[&str]) -> (Value, i32) {
        let mut command = self.sample.kept_command();
        for name in ["GOCACHE", "GOCACHEPROG", "GOFLAGS"] {
            command.env_remove(name);
        }
        command.args(["run", "--json"]).args(targets);
        document(&command.output().expect("the binary runs"))
    }

    /// Whether one green run reused the passes of all its targets, and not of some. Then why.
    #[track_caller]
    fn green(&self) -> (bool, Value) {
        let (report, exit) = self.run(self.targets);
        assert_eq!(exit, 0, "{report}");
        let rows = self.targets.iter().map(|name| target(&report, name));
        let (reused, notes): (Vec<_>, Vec<_>) = rows
            .map(|row| (!row["reused"].is_null(), row["cache"].clone()))
            .unzip();
        assert!(reused.iter().all(|one| *one == reused[0]), "{report}");
        (reused[0], notes.into())
    }

    #[track_caller]
    fn reused(&self) -> bool {
        self.green().0
    }
}

/// Runs `check` for each language, with one target and with two that share the step.
fn each(more: &str, body: &str, check: impl Fn(&Stepped) + Sync) {
    std::thread::scope(|scope| {
        for kind in [RUST, GO] {
            for targets in [&["t"][..], &["t", "u"]] {
                let check = &check;
                scope.spawn(move || check(&Stepped::new(kind, targets, more, body)));
            }
        }
    });
}

/// The first of four runs that reuses the passes, after which every one does.
#[track_caller]
fn first_reuse(more: &str, body: &str, expected: Option<usize>) {
    each(more, body, |project| {
        let (reused, notes): (Vec<_>, Vec<_>) = (0..4).map(|_| project.green()).unzip();
        let first = expected.unwrap_or(5);
        let wanted: Vec<_> = (1..=4).map(|run| run >= first).collect();
        assert_eq!(reused, wanted, "{notes:#?}");
    });
}

const NEW: &str = "mkdir -p data/gen\ndate +%s%N > data/gen/out.txt\n";

#[test]
fn a_step_that_writes_the_same_bytes_again_costs_one_more_run() {
    first_reuse(
        "",
        "mkdir -p data/gen\necho same > data/gen/out.txt\n",
        Some(3),
    );
}

#[test]
fn a_step_that_writes_only_what_is_missing_costs_one_more_run() {
    let body = "[ -e data/gen/out.txt ] || { mkdir -p data/gen\necho same > data/gen/out.txt; }\n";
    first_reuse("", body, Some(3));
}

#[test]
fn a_step_that_writes_new_bytes_each_time_ends_the_reuse_and_never_a_run() {
    first_reuse("", NEW, None);
}

#[test]
fn a_step_that_adds_a_file_each_time_ends_the_reuse_and_never_a_run() {
    first_reuse("", "mkdir -p data/gen\n: > data/gen/$(date +%s%N)\n", None);
}

#[test]
fn a_step_that_names_what_it_writes_keeps_the_reuse() {
    first_reuse("outputs = ['data/gen']\n", NEW, Some(2));
}

#[test]
fn a_step_that_names_what_it_reads_keeps_the_reuse() {
    first_reuse(NAMED, NEW, Some(2));
}

#[test]
fn an_ignored_file_that_only_the_step_reads_counts() {
    each("", "grep -q one data/local.in\n", |project| {
        let set = |text| write(project.sample.dir.path(), "data/local.in", text);
        assert!(!project.reused(), "the first run");
        assert!(project.reused(), "the same files");
        set("one more\n");
        let (reused, notes) = project.green();
        assert!(!reused, "{notes}");
        for note in notes.as_array().expect("one for each target") {
            assert_eq!(note["changed"].to_string(), "[\"ignored files\"]", "{note}");
        }
        set("two\n");
        let (report, exit) = project.run(project.targets);
        assert_eq!(exit, 3, "the step fails now: {report}");
    });
}

/// Such a step can start its program without a script, and one run can ask for one target alone.
/// Then nothing but the step makes the look go beyond the target's boundary.
#[test]
fn a_program_that_the_step_starts_itself_reads_what_git_ignores() {
    for kind in [RUST, GO] {
        let project = Stepped::new(kind, &["t"], "", "true\n");
        let dir = project.sample.dir.path();
        let config = std::fs::read_to_string(dir.join("fastgate.toml")).expect("a config");
        let direct = config.replace("'sh', 'prepare.sh'", "'grep', '-q', 'one', 'data/local.in'");
        assert_ne!(config, direct);
        write(dir, "fastgate.toml", &direct);
        commit(dir, "a step without a script");
        assert!(!project.reused(), "the first run");
        assert!(project.reused(), "the same files");
        write(dir, "data/local.in", "one more\n");
        assert!(!project.reused(), "the step may read it");
        write(dir, "data/local.in", "two\n");
        let (report, exit) = project.run(&["t"]);
        assert_eq!(exit, 3, "the step fails now: {report}");
    }
}

/// The step passes on a clean checkout alone, so no pass may answer for what it left behind. With
/// `outputs` the targets run one after another.
#[test]
fn a_step_that_fails_on_what_it_left_behind_stores_no_pass() {
    for more in ["", "outputs = ['data/gen']\n"] {
        each(more, "mkdir data/made\n", |project| {
            assert!(!project.reused(), "a clean checkout");
            let (report, exit) = project.run(project.targets);
            assert_eq!(exit, 3, "`data/made` is there now: {report}");
        });
    }
}

/// The target ran with what the step wrote, so its pass says nothing of what was there before.
#[test]
fn a_file_put_back_after_the_run_finds_no_pass() {
    each("", "echo two > data/local.in\n", |project| {
        for _ in 0..3 {
            assert!(!project.reused(), "the step wrote `two` in every run");
            write(project.sample.dir.path(), "data/local.in", "one\n");
        }
    });
}

/// A step that names its `inputs` is taken at its word.
#[test]
fn an_ignored_file_that_no_input_names_does_not_count() {
    each(NAMED, "cat data/local.in\n", |project| {
        assert!(!project.reused(), "the first run");
        write(project.sample.dir.path(), "data/local.in", "two\n");
        assert!(project.reused(), "the step says that it does not read it");
    });
}

#[test]
fn the_reason_names_the_step_and_the_line_to_write_before_the_ignore_rule() {
    each("", NEW, |project| {
        project.reused();
        let (report, _) = project.run(project.targets);
        for name in project.targets {
            let why = target(&report, name)["cache"]["why"].as_str();
            let why = why.unwrap_or_default();
            let step = why.find("`s` names no `inputs`").expect(why);
            assert!(why.contains("`[step.s]`") && why.contains("`inputs = ["));
            let rule = why.find(".fastignore");
            assert!(rule.is_none_or(|rule| step < rule), "{why}");
            assert!(rule.is_some() || project.targets.len() > 1, "{why}");
        }
    });
}

/// What keeps the ignored files from being read costs the pass too, and not the run.
#[test]
fn an_installed_package_out_of_the_checkout_costs_the_pass_and_not_the_run() {
    let beside = tempfile::tempdir().expect("a folder");
    each("", "true\n", |project| {
        let dir = project.sample.dir.path();
        write(dir, "node_modules/.package-lock.json", "{}");
        let link = dir.join("node_modules/linked");
        std::os::unix::fs::symlink(beside.path(), link).expect("a link");
        for _ in 0..2 {
            let (report, exit) = project.run(project.targets);
            assert_eq!(exit, 0, "{report}");
            for name in project.targets {
                let row = target(&report, name);
                assert!(row["reused"].is_null(), "{report}");
                let why = row["cache"]["why"].as_str().unwrap_or_default();
                assert!(why.contains("`s` names no `inputs`"), "{why}");
            }
        }
    });
}

/// The run looks before the steps for the target that runs and for the one whose pass it reuses.
#[test]
fn a_target_beside_a_reused_one_stores_its_pass() {
    each("", "true\n", |project| {
        for targets in [&["t"], project.targets] {
            let (report, exit) = project.run(targets);
            assert_eq!(exit, 0, "{report}");
        }
        assert!(project.reused(), "each target has its pass");
    });
}

/// The step runs before each part, and only the target above them names it.
#[test]
fn a_step_above_the_parts_of_a_target_counts_too() {
    each("", "true\n", |project| {
        let dir = project.sample.dir.path();
        let whole = format!(
            "needs = ['s']\nrunner = 'parts'\nparts = {:?}\n",
            project.targets
        );
        let part = |name| {
            let part = format!("[target.{name}]\nboundary = 'code'\nselection = 'opt-in'\n");
            part + project.kind
        };
        let parts: String = project.targets.iter().map(part).collect();
        configure(dir, "", &["whole"], &(whole + &parts));
        let reused = || {
            let (report, exit) = project.run(&["whole"]);
            assert_eq!(exit, 0, "{report}");
            !target(&report, "whole")["reused"].is_null()
        };
        assert!(!reused(), "the first run");
        assert!(reused(), "the same files");
        write(dir, "data/local.in", "two\n");
        assert!(!reused(), "the step may read it");
    });
}

/// Git does not list the file, so only the record of the pass can lead to it.
#[test]
fn a_changed_run_finds_an_edit_to_a_file_that_only_the_step_reads() {
    each("", "grep -q one data/local.in\n", |project| {
        assert!(!project.reused());
        let changed = ["--changed", "HEAD"];
        let selected = || {
            let (report, _) = project.run(&changed);
            report["verdict"]["targets"]["selected"].clone()
        };
        assert_eq!(selected(), 0);
        write(project.sample.dir.path(), "data/local.in", "two\n");
        assert_eq!(selected(), project.targets.len());
    });
}
