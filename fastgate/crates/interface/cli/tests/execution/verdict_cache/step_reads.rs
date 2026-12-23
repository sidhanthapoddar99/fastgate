//! A step that runs before a target may read any file, and nothing watches it. One that names no
//! `inputs` makes every ignored file count as it is right after the step, beyond the target's
//! packages and its boundary too. A change to one costs the target its pass and never its run,
//! whether one target needs the step or two share it.
//!
//! No step here starts a file outside the boundary, unless its test is about that: such a file
//! makes the whole checkout count, which hides what the boundary leaves out.

use crate::common::{
    Sample, commit, document, fixture, git, go_seed, target, write, write_project, write_script,
};
use serde_json::Value;
use std::path::Path;

const RUST: &str = "runner = 'rust'\nlib = true\nmanifest = 'app/Cargo.toml'\n";
const GO: &str =
    "runner = 'go'\ncwd = 'app'\nenv = { GOENV = 'off', GOFLAGS = '', GOTOOLCHAIN = 'local' }\n";
const COMMAND: &str = "runner = 'command'\ncommand = ['app/reporter']\njunit = true\n";
const REPORTER: &str = r#"#!/bin/sh
printf '%s\n' '<testsuite name="s"><testcase name="it" time="0"><properties><property name="fastgate.retries" value="0"/></properties></testcase></testsuite>' > "$FASTGATE_JUNIT"
"#;
const SCRIPT: &str = "command = ['sh', 'app/prepare.sh']\n";
const NAMED: &str = "command = ['sh', 'app/prepare.sh']\ninputs = ['app/prepare.sh']\n";
const LISTED: &str = "command = ['sh', 'app/prepare.sh']\noutputs = ['data/gen']\n";
/// A program outside the checkout, on the `PATH` of each run.
const PROGRAM: &str = "command = ['prepare']\n";

struct Stepped {
    kind: &'static str,
    sample: Sample,
    targets: &'static [&'static str],
    programs: tempfile::TempDir,
}

/// Commits a config with the step `s`, which has the lines `step`, and `targets`, which have
/// `each`.
fn configure(dir: &Path, step: &str, targets: &[&str], each: &str) {
    let mut config = format!("[step.s]\n{step}");
    config.push_str("[boundary.code]\npaths = ['app/**']\n");
    for name in targets {
        config.push_str(&format!("[target.{name}]\nboundary = 'code'\n{each}"));
    }
    write_project(dir.join("fastgate.toml"), &config).expect("a config");
    commit(dir, "a step before the tests");
}

impl Stepped {
    /// `targets` in the language that `kind` configures, whose step has the lines `step`. Its
    /// script and its program run `body`. Git ignores `data/`, which lies beside `app`.
    fn new(kind: &'static str, targets: &'static [&'static str], step: &str, body: &str) -> Self {
        let go = kind == GO;
        let sample = if go { go_seed::sample() } else { Sample::new() };
        let dir = sample.dir.path();
        if go {
            write(dir, "app/go.mod", "module example.test/m\n\ngo 1.24\n");
            let test = "package app\nimport \"testing\"\nfunc TestIt(t *testing.T) {}\n";
            write(dir, "app/app_test.go", test);
        } else if kind == COMMAND {
            std::fs::create_dir(dir.join("app")).expect("a folder");
            write_script(&dir.join("app/reporter"), REPORTER);
        } else {
            let package = "[package]\nname = 'app'\nversion = '0.1.0'\nedition = '2024'\n";
            write(dir, "app/Cargo.toml", package);
            write(dir, "app/src/lib.rs", "#[test]\nfn it() {}\n");
            fixture::lock(&dir.join("app"), "app");
        }
        write(
            dir,
            ".gitignore",
            "/app/target\n/app/gen/\n/data/\n/node_modules/\n",
        );
        write(dir, "data/local.in", "one\n");
        write(dir, "app/prepare.sh", body);
        let programs = tempfile::tempdir().expect("a folder");
        write_script(
            &programs.path().join("prepare"),
            &format!("#!/bin/sh\n{body}"),
        );
        configure(dir, step, targets, &format!("needs = ['s']\n{kind}"));
        if go {
            go_seed::fill_project(&sample);
        }
        Self {
            kind,
            sample,
            targets,
            programs,
        }
    }

    /// The report of one run of `targets` and its exit.
    fn run(&self, targets: &[&str]) -> (Value, i32) {
        self.run_in(self.sample.dir.path(), targets)
    }

    fn run_in(&self, dir: &Path, targets: &[&str]) -> (Value, i32) {
        let mut command = self.sample.kept_command();
        command.current_dir(dir);
        for name in ["GOCACHE", "GOCACHEPROG", "GOFLAGS"] {
            command.env_remove(name);
        }
        let path = std::env::var("PATH").expect("a search path");
        command.env("PATH", format!("{}:{path}", self.programs.path().display()));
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

/// Runs `check` for each runner, with one target and with two that share the step.
fn each(step: &str, body: &str, check: impl Fn(&Stepped) + Sync) {
    each_of(&[RUST, GO, COMMAND], step, body, check);
}

fn each_of(kinds: &[&'static str], step: &str, body: &str, check: impl Fn(&Stepped) + Sync) {
    std::thread::scope(|scope| {
        for kind in kinds {
            for targets in [&["t"][..], &["t", "u"]] {
                let check = &check;
                scope.spawn(move || check(&Stepped::new(kind, targets, step, body)));
            }
        }
    });
}

const SAME: &str = "mkdir -p data/gen\necho same > data/gen/out.txt\n";
const NEW: &str = "mkdir -p data/gen\ndate +%s%N > data/gen/out.txt\n";

/// Whatever the step writes, the second run finds it as the first one left it, and starts nothing.
#[test]
fn what_a_step_writes_ends_no_reuse() {
    let missing =
        "[ -e data/gen/out.txt ] || { mkdir -p data/gen\necho same > data/gen/out.txt; }\n";
    let more = "mkdir -p data/gen\n: > data/gen/$(date +%s%N)\n";
    let bodies = [
        (SCRIPT, SAME),
        (SCRIPT, missing),
        (SCRIPT, NEW),
        (SCRIPT, more),
    ];
    for (step, body) in bodies.into_iter().chain([(LISTED, NEW), (NAMED, NEW)]) {
        each(step, body, |project| {
            let (first, notes) = project.green();
            assert!(!first, "the first run: {notes}");
            for _ in 0..2 {
                let (reused, notes) = project.green();
                assert!(reused, "{step}{body}{notes}");
            }
        });
    }
}

#[test]
fn what_a_step_writes_inside_the_boundary_ends_no_reuse() {
    for bytes in ["echo same", "date +%s%N"] {
        let body = format!("mkdir -p app/gen\n{bytes} > app/gen/out.txt\n");
        for kind in [RUST, GO, COMMAND] {
            let project = Stepped::new(kind, &["t"], SCRIPT, &body);
            assert!(!project.reused(), "the first run");
            let (reused, notes) = project.green();
            assert!(reused, "{kind}{bytes}: {notes}");
        }
    }
}

/// The run makes the build folder beside a declared read, and then looks once more.
#[test]
fn a_build_folder_that_the_run_makes_ends_no_reuse() {
    let project = Stepped::new(RUST, &["t"], SCRIPT, NEW);
    let dir = project.sample.dir.path();
    write(dir, "app/note.txt", "one\n");
    let own = format!("needs = ['s']\nreads = ['app/*.txt']\n{RUST}");
    configure(dir, SCRIPT, project.targets, &own);
    assert!(!project.reused(), "the first run");
    let (reused, notes) = project.green();
    assert!(reused, "{notes}");
}

/// The target says that it writes the file, so its first pass holds for the file too.
#[test]
fn what_a_target_says_it_writes_ends_no_reuse() {
    let writes = "command = ['app/reporter']\nrewrites = ['app/gen/out.txt']\n";
    let kind = COMMAND.replace("command = ['app/reporter']\n", writes);
    let project = Stepped::new(COMMAND, &["t"], SCRIPT, "true\n");
    let dir = project.sample.dir.path();
    let script = "#!/bin/sh\nmkdir -p app/gen\necho same > app/gen/out.txt\n";
    write_script(
        &dir.join("app/reporter"),
        &REPORTER.replacen("#!/bin/sh\n", script, 1),
    );
    configure(
        dir,
        SCRIPT,
        project.targets,
        &format!("needs = ['s']\n{kind}"),
    );
    assert!(!project.reused(), "the first run");
    let (reused, notes) = project.green();
    assert!(reused, "{notes}");
}

/// What the step makes is not there yet, so its target finds the pass after the step has run.
#[test]
fn a_new_worktree_reuses_the_pass_of_another_after_its_steps() {
    each(SCRIPT, SAME, |project| {
        // Git ignores this folder of the sample, so a new worktree has none.
        let settings = project.sample.dir.path().join(".fastgate-settings");
        std::fs::remove_dir_all(settings).expect("removed");
        assert!(!project.reused(), "the first run");
        let beside = tempfile::tempdir().expect("a folder");
        let other = beside.path().join("other");
        let place = other.to_str().expect("a plain path");
        let words = ["worktree", "add", "-q", "--detach", place];
        git(project.sample.dir.path(), &words);
        write(&other, "data/local.in", "one\n");
        if project.kind == COMMAND {
            // Git gives the script the mode that the umask allows, and the mode of a program counts.
            write_script(&other.join("app/reporter"), REPORTER);
        }
        let (report, exit) = project.run_in(&other, project.targets);
        assert_eq!(exit, 0, "{report}");
        assert!(other.join("data/gen/out.txt").exists(), "{report}");
        for name in project.targets {
            assert!(!target(&report, name)["reused"].is_null(), "{report}");
        }
    });
}

/// Checks that a file which the step alone reads, outside the boundary, counts.
fn only_the_step_reads(step: &str) {
    each(step, "grep -q one data/local.in\n", |project| {
        let set = |text| write(project.sample.dir.path(), "data/local.in", text);
        assert!(!project.reused(), "the first run");
        assert!(project.reused(), "the same files");
        set("one more\n");
        let (reused, notes) = project.green();
        assert!(!reused, "{notes}");
        for note in notes.as_array().expect("one for each target") {
            let changed = note["changed"].to_string();
            assert_eq!(
                changed, "[\"ignored files that a step may read\"]",
                "{note}"
            );
            let first = &note["changed_ignored"]["paths"][0];
            // Of two workers that store at once, one leaves out what names the files.
            if project.targets.len() == 1 || !first.is_null() {
                assert_eq!(first["path"], "data/local.in", "{note}");
                assert_eq!(first["change"], "changed", "{note}");
            }
        }
        set("two\n");
        let (report, exit) = project.run(project.targets);
        assert_eq!(exit, 3, "the step fails now: {report}");
    });
}

#[test]
fn an_ignored_file_that_a_script_of_the_step_reads_counts() {
    only_the_step_reads(SCRIPT);
}

#[test]
fn an_ignored_file_that_the_words_of_the_step_read_counts() {
    only_the_step_reads("command = ['sh', '-c', 'grep -q one data/local.in']\n");
}

#[test]
fn an_ignored_file_that_a_program_of_the_step_reads_counts() {
    only_the_step_reads(PROGRAM);
}

/// No script leads the run to the rest of the checkout here.
#[test]
fn an_ignored_file_that_the_step_names_to_a_program_counts() {
    only_the_step_reads("command = ['grep', '-q', 'one', 'data/local.in']\n");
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

/// What keeps the ignored files from being read costs the pass too, and not the run. A command
/// target counts the installed packages itself, as an input that its steps must leave alone.
#[test]
fn an_installed_package_out_of_the_checkout_costs_the_pass_and_not_the_run() {
    let beside = tempfile::tempdir().expect("a folder");
    each_of(&[RUST, GO], SCRIPT, "true\n", |project| {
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
                assert!(why.contains("node_modules/linked"), "{why}");
            }
        }
    });
}

/// The run looks before the steps for the target that runs and for the one whose pass it reuses.
#[test]
fn a_target_beside_a_reused_one_stores_its_pass() {
    each(SCRIPT, "true\n", |project| {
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
    each(SCRIPT, NEW, |project| {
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
        configure(dir, SCRIPT, &["whole"], &(whole + &parts));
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
    each(SCRIPT, "grep -q one data/local.in\n", |project| {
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

/// A step makes what keeps the ignored files from being read, and a target that cannot store its
/// pass still starts.
#[test]
fn a_step_that_leads_a_package_out_of_the_checkout_costs_the_pass_and_not_the_run() {
    let body = "mkdir -p node_modules\n: > node_modules/.package-lock.json\n\
                [ -e node_modules/linked ] || ln -s \"${0%/*}\" node_modules/linked\n";
    each_of(&[RUST, GO], PROGRAM, body, |project| {
        for _ in 0..2 {
            let (report, exit) = project.run(project.targets);
            assert_eq!(exit, 0, "{report}");
            for name in project.targets {
                let row = target(&report, name);
                assert!(row["reused"].is_null(), "{report}");
                let why = row["cache"]["why"].as_str().unwrap_or_default();
                assert!(why.contains("node_modules/linked"), "{why}");
            }
        }
    });
}

/// The first target to run makes the link, after the look that follows the shared step.
#[test]
fn a_target_that_leads_a_package_out_of_the_checkout_stops_no_later_one() {
    let project = Stepped::new(GO, &["t", "u"], SCRIPT, "true\n");
    let dir = project.sample.dir.path();
    let test = "package app\nimport (\n\"os\"\n\"testing\"\n)\nfunc TestIt(t *testing.T) {\n\
                os.MkdirAll(\"../node_modules\", 0o755)\n\
                os.WriteFile(\"../node_modules/.package-lock.json\", nil, 0o644)\n\
                os.Symlink(\"/usr\", \"../node_modules/linked\")\n}\n";
    write(dir, "app/app_test.go", test);
    let step = format!("{SCRIPT}[share]\ncpu = '1'\n");
    configure(dir, &step, project.targets, &format!("needs = ['s']\n{GO}"));
    for _ in 0..2 {
        let (report, exit) = project.run(project.targets);
        assert_eq!(exit, 0, "{report}");
        assert!(dir.join("node_modules/linked").is_symlink(), "{report}");
    }
}

/// A test writes a file after the step that runs before a later target too. That target's pass says
/// nothing of the file as it is now, because the step has not run with it.
#[test]
fn a_later_target_counts_the_files_as_the_step_left_them() {
    // One leaf at a time, each in a worker of its own.
    let workers = format!("{SCRIPT}[share]\ncpu = '1'\n");
    std::thread::scope(|scope| {
        scope.spawn(|| later_targets(&workers, Some("data/local.in")));
        for before in [Some("data/local.in"), Some("app/gen/local.in"), None] {
            scope.spawn(move || later_targets(LISTED, before));
        }
    });
}

/// The first target writes what `before` names, or makes a new file inside the boundary.
fn later_targets(step: &str, before: Option<&str>) {
    let project = Stepped::new(GO, &["first", "later", "go", "whole"], step, "true\n");
    let dir = project.sample.dir.path();
    if let Some(read) = before {
        write(dir, read, "one\n");
    }
    write_script(&dir.join("app/reporter"), REPORTER);
    let read = before.unwrap_or("app/gen/local.in");
    let folder = read.trim_end_matches("/local.in");
    let writes = format!("mkdir -p {folder}\ngrep -qs two {read} || echo two > {read}\n");
    let reporter = REPORTER.replacen("#!/bin/sh\n", &format!("#!/bin/sh\n{writes}"), 1);
    write_script(&dir.join("app/writer"), &reporter);
    let needs = "boundary = 'code'\nneeds = ['s']\n";
    let first = COMMAND.replace("app/reporter", "app/writer");
    let config = format!(
        "[step.s]\n{step}[boundary.code]\npaths = ['app/**']\n\
         [target.first]\n{needs}{first}[target.later]\n{needs}{COMMAND}\
         [target.go]\n{needs}{GO}\
         [target.whole]\n{needs}runner = 'parts'\nparts = ['part']\n\
         [target.part]\nboundary = 'code'\nselection = 'opt-in'\n{GO}"
    );
    write_project(dir.join("fastgate.toml"), &config).expect("a config");
    commit(dir, "four targets behind one step");
    for reused in [false, false, true] {
        let (report, exit) = project.run(project.targets);
        assert_eq!(exit, 0, "{report}");
        for name in project.targets {
            let row = target(&report, name);
            assert_eq!(!row["reused"].is_null(), reused, "{step}{before:?}: {row}");
        }
    }
}

/// The step began with what the listed file held before, so the pass may not name what it holds now.
#[test]
fn a_listed_file_that_changes_while_the_steps_run_costs_the_pass() {
    let body = "[ -e data/gen ] || { mkdir data/gen\necho more >> app/note; }\n";
    for kind in [RUST, GO, COMMAND] {
        let project = Stepped::new(kind, &["t"], SCRIPT, body);
        let dir = project.sample.dir.path();
        write(dir, "app/note", "one\n");
        commit(dir, "a note");
        assert!(!project.reused(), "the first run");
        let (reused, notes) = project.green();
        assert!(!reused, "{kind}{notes}");
        assert!(project.reused(), "the same files");
    }
}

/// A target whose pass was reused stands behind a step that may read what the test of `beside`
/// writes. That costs its next run the reuse, and this run nothing.
#[test]
fn a_file_that_another_target_writes_takes_back_no_reused_pass() {
    for step in [SCRIPT, LISTED] {
        each(step, "true\n", |project| beside_a_writer(project, step));
    }
}

fn beside_a_writer(project: &Stepped, step: &str) {
    let dir = project.sample.dir.path();
    let writes = "#!/bin/sh\nmkdir -p data\ndate +%s%N > data/report.txt\n";
    std::fs::create_dir(dir.join("beside")).expect("a folder");
    let reporter = REPORTER.replacen("#!/bin/sh\n", writes, 1);
    write_script(&dir.join("beside/reporter"), &reporter);
    write(dir, "beside/note", "one\n");
    let beside = COMMAND.replace("app/reporter", "beside/reporter");
    let step = format!(
        "{step}[boundary.aside]\npaths = ['beside/**']\n\
         [target.beside]\nboundary = 'aside'\n{beside}"
    );
    let own = format!("needs = ['s']\n{}", project.kind);
    configure(dir, &step, project.targets, &own);
    let all = [project.targets, &["beside"]].concat();
    let run = |wanted: Option<bool>| {
        let (report, exit) = project.run(&all);
        assert_eq!(exit, 0, "{report}");
        for name in project.targets {
            let row = target(&report, name);
            let reused = !row["reused"].is_null();
            assert_eq!(reused, wanted.unwrap_or(reused), "{row}");
        }
    };
    // The first report may come before or after the step. The second run writes none.
    run(None);
    run(None);
    for bytes in ["two\n", "three\n"] {
        write(dir, "beside/note", bytes);
        run(Some(true));
        // The step has not run with the new report.
        run(Some(false));
    }
}

/// A file inside the boundary of one target that the shared step makes runs the step again, for each
/// target. That second run read what the first one left, so the passes rest on it.
#[test]
fn a_second_run_of_the_shared_step_costs_no_other_target_its_pass() {
    let body = "for dir in app/gen data/gen; do\n[ -e $dir ] || { mkdir $dir\n\
                echo same > $dir/out.txt; }\ndone\n";
    let project = Stepped::new(GO, &["t", "u"], SCRIPT, body);
    let dir = project.sample.dir.path();
    write_script(&dir.join("app/reporter"), REPORTER);
    let needs = "boundary = 'code'\nneeds = ['s']\n";
    let config = format!(
        "[step.s]\n{SCRIPT}[boundary.code]\npaths = ['app/**']\n\
         [target.t]\n{needs}{COMMAND}[target.u]\n{needs}{GO}"
    );
    write_project(dir.join("fastgate.toml"), &config).expect("a config");
    commit(dir, "two runners behind one step");
    assert!(!project.reused(), "the first run");
    assert!(project.reused(), "what the second run of the step found");
}
