//! What a recipe makes before the tests: its blocks run only when a test that must run needs them,
//! and a test counts the content of the files, never that a block ran.

mod packages;
#[cfg(target_os = "linux")]
mod ram_folder;
mod rerun_cause;
mod selected;
mod unnamed;

use super::whole::Project;
use crate::common::{commit, document, target};
use serde_json::Value;
use std::fs;
use std::path::Path;

/// Two checks of one script, which both need the recipe `types`.
const APP: &str = "\
paths: [note, 'data/**']
custom:
  unit: { type: test, run: [sh, note], reads: [], recipes: [types] }
  more: { type: test, run: [sh, note], reads: [], recipes: [types] }
";
const BOTH: [&str; 2] = ["app.unit", "app.more"];
const TYPES: &str = "\
run:
  - [sh, seed/types]
reads: [seed/input.txt]
writes: [made/types]
";
const MAKES: &str =
    "echo made >> 'GIT/made'\nmkdir -p made\nhead -n 1 seed/input.txt > made/types\n";
const READS: &str = "echo run >> 'GIT/ran'\ngrep -q good made/types\n";

fn project() -> Project {
    let config = [("boundaries/app.yaml", APP), ("recipes/types.yaml", TYPES)];
    let project = Project::custom_with(&config);
    project.write(".gitignore", "/target\n/made\n");
    project.write("seed/input.txt", "good\n");
    project.write("seed/types", MAKES);
    project.write("note", READS);
    commit(project.root(), "a recipe before the tests");
    project
}

/// How often the block ran since the last question.
fn made(root: &Path) -> usize {
    let notes = root.join(".git/made");
    let text = fs::read_to_string(&notes).unwrap_or_default();
    let _ = fs::remove_file(notes);
    text.lines().count()
}

/// How often the block ran, how many of `names` reused a pass, and the exit.
fn asked(project: &Project, words: &[&str], names: &[&str]) -> ((usize, usize, i32), Value) {
    let mut command = project.sample.kept_command();
    let out = command.args(words).arg("--json").args(names).output();
    let (report, exit) = document(&out.expect("the binary runs"));
    let reused = |name: &&&str| !target(&report, name)["reused"].is_null();
    let count = names.iter().filter(reused).count();
    ((made(project.root()), count, exit), report)
}

#[test]
fn a_block_runs_for_the_tests_that_must_run_and_its_content_decides_the_rest() {
    for names in [&BOTH[..1], &BOTH] {
        let project = project();
        let all = names.len();
        let run = |words: &[&str]| {
            let words = [&["run", "--only", "tests", "--no-fail-fast"][..], words].concat();
            asked(&project, &words, names)
        };
        let check = |want: (usize, usize, i32), what: &str| {
            let (got, report) = run(&[]);
            assert_eq!(got, want, "{what}: {report:#}");
            report
        };
        let report = check((1, 0, 0), "nothing is there yet");
        assert_eq!(report["steps"][0]["name"], "types", "{report}");
        check((0, all, 0), "nothing changed");
        project.write("seed/input.txt", "good\nmore\n");
        check((1, all, 0), "the block makes the same again");
        fs::remove_dir_all(project.root().join("made")).expect("removed");
        check((1, all, 0), "what it made was gone");
        project.write("made/types", "bad\n");
        check((1, all, 0), "somebody wrote its file");
        project.write("seed/input.txt", "good, and new\n");
        check((1, 0, 0), "the block makes something else");
        assert_eq!(run(&["--no-cache"]).0, (1, 0, 0), "one run makes it once");

        project.write("seed/types", "echo no such type\nexit 3\n");
        let report = check((0, 0, 3), "the block fails");
        for name in names {
            let said = report["diagnostics"].to_string();
            let why = format!("target `{name}` did not run: recipe `types` failed");
            assert!(said.contains("FG6025") && said.contains(&why), "{report:#}");
        }
        assert_eq!(report["steps"][0]["passed"], false, "{report:#}");
        project.write("seed/types", MAKES);
        check((1, all, 0), "the block works again");
    }
}

#[test]
fn a_gate_runs_the_block_once_and_then_keeps_it() {
    let project = project();
    let gate = || asked(&project, &["run", "--only", "tests"], &[]);
    let (got, report) = gate();
    assert_eq!(got, (1, 0, 0), "{report:#}");
    let (got, report) = gate();
    assert_eq!(got, (0, 0, 0), "{report:#}");
    project.write("seed/types", "exit 3\n");
    let (got, report) = gate();
    assert_eq!((got.0, got.2), (0, 3), "{report:#}");
}

#[cfg(unix)]
#[test]
fn a_recipe_output_counts_execute_permission_but_not_its_other_mode_bits() {
    let project = project();
    project.write(
        "seed/types",
        "echo made >> GIT/made\nmkdir -p made\necho good > made/types\nchmod $(cat seed/input.txt) made/types\n",
    );
    project.write("note", "test -x made/types\n");
    let names = &BOTH[..1];
    for (mode, want) in [("700", (1, 0, 0)), ("755", (1, 1, 0)), ("644", (1, 0, 1))] {
        project.write("seed/input.txt", mode);
        let (got, report) = asked(&project, &["run", "--only", "tests"], names);
        assert_eq!(got, want, "mode {mode}: {report:#}");
    }
}

/// A recipe can leave every byte in place yet make one program unusable.
#[cfg(target_os = "linux")]
#[test]
fn changing_one_execute_bit_reruns_the_check_without_reading_other_settled_outputs() {
    use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
    use std::mem::MaybeUninit;

    let types = TYPES.replace("made/types", "'made/**'");
    let config = [("boundaries/app.yaml", APP), ("recipes/types.yaml", &types)];
    let project = Project::custom_with(&config);
    project.write(".gitignore", "/made/\n");
    project.write("seed/input.txt", "700");
    project.write("note", "test -x made/tool\n");
    project.write(
        "seed/types",
        "echo made >> GIT/made\nchmod $(cat seed/input.txt) made/tool\n",
    );
    for index in 0..64 {
        project.write(&format!("made/other{index}"), "unchanged");
    }
    project.write("made/tool", "same bytes");
    commit(project.root(), "a generator that changes permissions");
    let run = || asked(&project, &["run", "--only", "tests"], &BOTH[..1]);
    assert_eq!(run().0, (1, 0, 0));
    // The next look must be past the filesystem's quiet window to save settled stamps.
    std::thread::sleep(fastgate_base::fs::file::QUIET);
    assert_eq!(run().0, (0, 1, 0));
    let fd = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).unwrap();
    inotify::add_watch(&fd, project.root().join("made"), WatchFlags::ACCESS).unwrap();
    project.write("seed/input.txt", "600");
    let (got, report) = run();
    let mut buffer = [MaybeUninit::uninit(); 4096];
    let mut reader = inotify::Reader::new(fd, &mut buffer);
    let mut reads = std::collections::BTreeSet::new();
    while let Ok(event) = reader.next() {
        assert!(!event.events().contains(ReadFlags::QUEUE_OVERFLOW));
        if let Some(name) = event.file_name() {
            reads.insert(name.to_bytes().to_vec());
        }
    }
    assert_eq!(reads, std::collections::BTreeSet::from([b"tool".to_vec()]));
    assert_eq!(got, (1, 0, 1), "{report:#}");
}
