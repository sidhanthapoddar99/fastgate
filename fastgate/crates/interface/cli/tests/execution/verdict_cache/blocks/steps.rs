//! A run that is really killed right before and right after each step in which a failure ends the
//! older passes, in which the next run settles what a killed one left, and in which a target gets its
//! reuse back. The next run must start the test each time, although a pass over the same files is or
//! was there.

use super::*;
use sha2::{Digest, Sha256};
use std::path::Path;

const WHOLE: &str = "run --json --no-fail-fast t";
const FRESH: &str = "run --json --no-fail-fast --no-cache t";

/// The folder in which a test asks at which step the next run is held.
fn steps(project: &Project) -> PathBuf {
    let folder = crate::common::scratch_runtime(&project.sample.runtime()).join("held-steps");
    fs::create_dir_all(&folder).expect("a folder");
    folder
}

fn hold(project: &Project, step: &str) {
    fs::write(steps(project).join(step), "").expect("written");
}

fn start(project: &Project, words: &str) -> Child {
    let mut command = project.sample.kept_command();
    command.envs(project.capacity).args(words.split(' '));
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    command.spawn().expect("the binary starts")
}

/// Waits until the run `child` is held at its step.
#[track_caller]
fn is_held(project: &Project, child: &mut Child) {
    let held = steps(project).join("held");
    until(|| {
        let ended = child.try_wait().expect("a state");
        assert!(ended.is_none(), "it came to no such step: {ended:?}");
        held.exists()
    });
}

/// Kills every process of the run `child`, which is held.
#[track_caller]
fn kill(project: &Project, child: Child) {
    kill_every_fastgate(&project.sample);
    let out = child.wait_with_output().expect("it ends");
    assert_eq!(out.status.signal(), Some(9), "{out:?}");
    fs::remove_file(steps(project).join("held")).expect("it was held");
}

/// Kills the run that `words` ask for at `step` of its red end. It looked for a pass before a green run
/// left one. No file goes in the folder of the marks from before the first red case on when `marked` is
/// given, and none at that path, where the other half of the mark goes.
#[track_caller]
fn red_and_killed(project: &Project, words: &str, step: &str, marked: Option<&Path>) {
    let other = project.git.join("other");
    fs::create_dir(&other).expect("a folder");
    let mut run = start(project, words);
    until(|| other.join("first").is_dir());
    project.fresh_once("the other run is under way");
    let shut = marked.map(|mark| {
        fs::create_dir(mark).expect("a folder in the place of the mark");
        Shut::new(project, &["marks"])
    });
    hold(project, step);
    fs::write(other.join("enough"), "").expect("written");
    fs::write(other.join("go"), "1").expect("written");
    is_held(project, &mut run);
    kill(project, run);
    fs::remove_dir_all(&other).expect("removed");
    drop(shut);
    if let Some(mark) = marked {
        fs::remove_dir(mark).expect("removed");
    }
}

/// Another text for the files of the target, which no run saw.
fn other_files(project: &Project) {
    let ran = project.ran();
    project.write("data/input.txt", &format!("{ran} runs so far"));
}

/// Other files, and the path beside the passes where the mark of a failure over them goes. The mark in
/// the marks' own folder has the same name, and a run that is killed after that one leaves no other.
fn other_files_and_their_mark(project: &Project) -> PathBuf {
    let marks = store(project).join("marks");
    let names = || -> std::collections::BTreeSet<_> {
        let entries = fs::read_dir(&marks).expect("the marks");
        entries
            .map(|entry| entry.expect("an entry").file_name())
            .collect()
    };
    let before = names();
    other_files(project);
    red_and_killed(project, FRESH, "after mark", None);
    let after = names();
    let mut new = after.difference(&before);
    let name = new.next().expect("a mark");
    assert_eq!(new.next(), None, "one mark");
    store(project).join(name)
}

/// The red case is known, and nobody was told of it yet or somebody was.
#[test]
fn a_run_killed_at_a_step_of_its_red_mark_ends_the_pass() {
    let project = project();
    for words in [WHOLE, SOME] {
        for step in ["before mark", "after mark", "before lift", "after lift"] {
            other_files(&project);
            red_and_killed(&project, words, step, None);
            project.fresh_once(&format!("{words}, killed {step}"));
        }
    }
}

/// The mark finds no room, so the passes go, and a marker is put in their place. A run that looks for no
/// pass has no block, so each of its steps stands alone. Killed before the first of them, with every
/// process that it has, it leaves the older pass: nobody heard of the case.
#[test]
fn a_run_killed_at_a_step_of_the_way_out_ends_the_pass() {
    let project = project();
    project.fresh_once("the store is there");
    let steps = [
        "after passes",
        "before marker",
        "after marker",
        "before passes",
    ];
    for (words, steps) in [(SOME, &steps[..]), (FRESH, &steps[..3])] {
        for step in steps {
            let mark = other_files_and_their_mark(&project);
            red_and_killed(&project, words, step, Some(&mark));
            project.fresh_once(&format!("{words}, killed {step}"));
        }
    }
}

/// The same for a run without a block whose mark finds its room.
#[test]
fn a_fresh_run_killed_after_its_red_mark_ends_the_pass() {
    let project = project();
    red_and_killed(&project, FRESH, "after mark", None);
    project.fresh_once("the mark alone says it");
}

/// A green run leaves its pass while the other one stands at its block. Before the block no process of
/// the target ran and none can have failed, so the pass is right.
#[test]
fn a_run_killed_once_it_has_its_block_ends_the_pass() {
    let project = project();
    for (step, answers) in [("before block", true), ("after block", false)] {
        for beside in [false, true] {
            project.write("data/input.txt", &format!("{step}, {beside}"));
            hold(&project, step);
            let mut run = start(&project, WHOLE);
            is_held(&project, &mut run);
            let before = project.ran();
            if beside {
                project.fresh_once("the other run is held");
            }
            kill(&project, run);
            assert_eq!(
                project.ran(),
                before + usize::from(beside),
                "it ran nothing"
            );
            match beside && answers {
                true => drop(project.reused("nothing of the target ran")),
                false => drop(project.fresh_once(&format!("killed {step}, {beside}"))),
            }
        }
    }
}

/// The next run turns the block that a killed one left into a mark, and is killed over it too.
#[test]
fn a_run_killed_while_it_settles_a_left_block_ends_the_pass() {
    let project = project();
    for step in ["before mark", "after mark", "before lift", "after lift"] {
        other_files(&project);
        red_and_killed(&project, SOME, "before mark", None);
        hold(&project, step);
        let mut next = start(&project, WHOLE);
        is_held(&project, &mut next);
        kill(&project, next);
        project.fresh_once(&format!("the next run was killed {step}"));
    }
}

/// The marker of a failure that found no room stands there, and a pass from before it too: a version of
/// fastgate that knows neither can have stored it late, or a deletion can have failed.
#[test]
fn a_run_killed_while_it_brings_the_reuse_back_brings_no_older_pass_back() {
    let project = project();
    project.fresh_once("the store is there");
    let marker = format!("disabled-{}", hex(&Sha256::digest(b"t")));
    for step in [
        "before mark",
        "after mark",
        "before passes",
        "after passes",
        "before lift marker",
        "after lift marker",
    ] {
        project.write("data/input.txt", step);
        project.fresh_once("a pass");
        fs::write(store(&project).join(&marker), "").expect("written");
        hold(&project, step);
        let mut next = start(&project, WHOLE);
        is_held(&project, &mut next);
        kill(&project, next);
        project.fresh_once(&format!("killed {step}"));
        assert!(!store(&project).join(&marker).exists(), "{step}");
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
