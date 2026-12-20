//! A target can start in a folder that a step it needs makes. On a fresh checkout the folder is not
//! there when the run first looks, and a version manager cannot be asked anything in it yet.
use super::*;
use std::path::{Path, PathBuf};

/// A version manager outside the checkout: `tool` is its stand-in, and the manager answers
/// `which tool` with the real program, which checks that its first argument is a file. With
/// `answers` false the manager gives no answer.
fn manager(dir: &Path, answers: bool) -> PathBuf {
    let tool = dir.join("real/tool");
    std::fs::create_dir_all(tool.parent().unwrap()).unwrap();
    common::write_script(&tool, "#!/bin/sh\ntest -f \"$1\"\n");
    let manager = dir.join(".mise/bin/mise");
    let shim = dir.join(".mise/shims/tool");
    std::fs::create_dir_all(manager.parent().unwrap()).unwrap();
    std::fs::create_dir_all(shim.parent().unwrap()).unwrap();
    let which = match answers {
        true => format!("echo '{}'; exit", tool.display()),
        false => "exit 1".to_owned(),
    };
    let body = format!(
        "#!/bin/sh\nif [ \"$1 $2\" = 'which tool' ]; then {which}; fi\nexec '{}' \"$@\"\n",
        tool.display()
    );
    common::write_script(&manager, &body);
    std::os::unix::fs::symlink(&manager, &shim).unwrap();
    shim
}

/// The step `view` copies `seed` into `made/view`, which Git and fastgate ignore. `inview` starts
/// there through the manager's stand-in and `plain` starts at the root. Both need the step.
fn made_by_a_step(cwd: &str, answers: bool) -> (Sample, tempfile::TempDir) {
    let s = Sample::new();
    let outside = tempfile::tempdir().unwrap();
    let shim = manager(outside.path(), answers);
    let text = format!(
        "[boundary.fixture]\npaths=['**']\n[step.view]\ncommand=['sh','-ec','echo run >> .git/attempts; mkdir -p made/view; cp seed made/view/seed']\n\
[target.inview]\nneeds=['view']\nrunner='command'\ncwd='{cwd}'\ncommand=['{}','seed']\n\
[target.plain]\nneeds=['view']\nrunner='command'\ncommand=['sh','-c','test -f seed']\n",
        shim.display()
    );
    common::write_project(s.dir.path().join("fastgate.toml"), text).unwrap();
    s.write("seed", "one");
    s.write(".gitignore", "made\n");
    s.write(".fastignore", "made\n");
    common::commit(s.dir.path(), "a target in a folder that a step makes");
    (s, outside)
}

fn run(s: &Sample, expected: i32) -> Value {
    let (doc, out) = s.json_env(
        &["run", "--cache", "--no-fail-fast"],
        &[common::FIXED_QUEUE],
    );
    assert_eq!(code(&out), expected, "{doc}");
    doc
}

fn attempts(s: &Sample) -> usize {
    let made = std::fs::read_to_string(s.dir.path().join(".git/attempts")).unwrap_or_default();
    made.lines().count()
}

fn reused(doc: &Value, name: &str) -> bool {
    let row = common::target(doc, name);
    assert_eq!(row["status"], "passed", "{doc}");
    !row["reused"].is_null()
}

/// The steps make the folder on the first run, a later run reuses both passes, and once the
/// folder is gone again a run still reuses them, or runs both when an input changed.
#[test]
fn a_folder_a_step_makes_lets_every_consumer_start_on_a_fresh_checkout() {
    let (s, _outside) = made_by_a_step("made/view", true);
    let doc = run(&s, 0);
    for name in ["inview", "plain"] {
        assert!(!reused(&doc, name), "{doc}");
        let note = &common::target(&doc, name)["cache"]["preparation"];
        assert_ne!(note["outcome"], "unproven", "{note}");
    }
    let made = attempts(&s);
    let doc = run(&s, 0);
    assert!(reused(&doc, "inview") && reused(&doc, "plain"), "{doc}");
    assert_eq!(attempts(&s), made, "{doc}");
    let folder = s.dir.path().join("made");
    std::fs::remove_dir_all(&folder).unwrap();
    let doc = run(&s, 0);
    assert!(reused(&doc, "inview") && reused(&doc, "plain"), "{doc}");
    std::fs::remove_dir_all(&folder).ok();
    s.write("seed", "two");
    let doc = run(&s, 0);
    assert!(!reused(&doc, "inview") && !reused(&doc, "plain"), "{doc}");
    assert!(attempts(&s) > made, "{doc}");
}

/// A folder that no step makes is no pass: the target fails before it starts, naming the folder.
#[test]
fn a_folder_no_step_makes_fails_its_target_and_names_the_folder() {
    let (s, _outside) = made_by_a_step("made/never", true);
    let doc = run(&s, 3);
    let row = common::target(&doc, "inview");
    assert_ne!(row["status"], "passed", "{doc}");
    let text = doc.to_string();
    assert!(
        text.contains("target `inview` cannot start in `made/never`"),
        "{doc}"
    );
    assert_eq!(common::target(&doc, "plain")["status"], "passed", "{doc}");
}

/// A look that gives a consumer no revision stops the recipe's consumers, and the note says
/// which consumer lacked it, on which side of the steps, and why.
#[test]
fn incomplete_evidence_names_the_consumer_and_why() {
    let (s, _outside) = made_by_a_step("made/view", false);
    let doc = run(&s, 3);
    let note = &common::target(&doc, "plain")["cache"]["preparation"];
    assert_eq!(note["outcome"], "unproven", "{note}");
    assert_eq!(note["unverified_count"], 2, "{note}");
    for (row, when) in note["unverified"]
        .as_array()
        .unwrap()
        .iter()
        .zip(["before", "after"])
    {
        assert_eq!(row["target"], "inview", "{note}");
        let why = row["why"].as_str().unwrap();
        assert!(why.starts_with(&format!("{when} the steps: ")), "{note}");
    }
    let text = doc.to_string();
    assert!(
        text.contains("No evidence for `inview` before the steps: "),
        "{doc}"
    );
}
