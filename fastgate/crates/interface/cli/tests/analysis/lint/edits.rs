//! Files that change while a lint runs.

use super::{LINTED, PYTHON, RUFF, fixture};
use crate::common::busy::Busy;
use crate::common::{assert_json_exit, code, commit, git, guard_off, write};
use fastgate_fake_systemd::{FakeSystemd, Rule};
use std::fs;

/// This tool lists a nonstandard input because of its config. The cache beside it
/// has the same Git status but is absent from the tool's list.
fn listing_custom_input() -> String {
    let change = r#"if [ "$file" = generated/item.custom ] && [ -f ../.git/race ]; then
                echo other > "$file"
                cat "$file" > ../.git/read-it
                echo new > "$file"
            fi
            if grep -q bad"#;
    RUFF.replace("a.py b.py;", "a.py b.py generated/item.custom;")
        .replace("b.py|./b.py)", "b.py|./b.py|generated/item.custom)")
        .replace("if grep -q bad", change)
}

fn two_linters() -> crate::common::Sample {
    let sample = fixture();
    sample.write(PYTHON, &LINTED.replace("app/a.py, app/b.py", "app/**"));
    sample.write(".gitignore", "app/generated/\n");
    sample.write("app/b.py", "clean\n");
    sample.write("app/ruff", &listing_custom_input());
    sample.write("app/generated/item.pyc", "old\n");
    sample.write("app/generated/item.custom", "good\n");
    let side = LINTED.replace("app", "side");
    sample.write(".fastgate/boundaries/side.yaml", &side);
    sample.write("side/ruff", RUFF);
    sample.write("side/ruff.toml", "");
    sample.write("side/a.py", "clean\n");
    sample.write("side/b.py", "clean\n");
    commit(sample.dir.path(), "two linters with their own inputs");
    // A config edit selects the entire unit, so a stored pass can answer.
    let select = "respect-gitignore = false\nextend-include = ['*.custom']\n";
    sample.write("app/ruff.toml", select);
    sample.write("side/ruff.toml", "# check the full unit\n");
    sample
}

#[test]
fn an_ignored_candidate_can_change_in_the_queue_but_a_listed_input_must_hold() {
    let sample = two_linters();
    let args = ["run", "python.lint", "--json"];
    let check = || sample.kept_command().args(args).output().unwrap();
    let busy = Busy::new(&sample);
    let (run, _) = busy.waiting(&args, &[]);
    sample.write("app/generated/item.pyc", "new\n");
    busy.free();
    let doc = assert_json_exit(&run.wait_with_output().unwrap(), 0);
    assert_eq!(doc["targets"][0]["checked"], 3, "{doc}");
    let warm = assert_json_exit(&check(), 0);
    assert!(!warm["targets"][0]["reused"].is_null(), "{warm}");

    // Only the second unit needs a grant. The first loses its pass during the wait.
    let busy = Busy::new(&sample);
    let (run, _) = busy.waiting(&["run", "--only", "lint", "--delta", "HEAD", "--json"], &[]);
    sample.write("app/generated/item.custom", "bad\n");
    busy.free();
    let red = assert_json_exit(&run.wait_with_output().unwrap(), 1);
    assert!(red.to_string().contains("generated/item.custom"), "{red}");
    assert_json_exit(&check(), 1);

    // The tool now reads a different value and restores the file before it exits.
    sample.write("app/generated/item.custom", "new\n");
    sample.write(".git/race", "");
    let doc = assert_json_exit(&check(), 3);
    assert!(doc.to_string().contains("FG9013"), "{doc}");
    let root = sample.dir.path();
    assert_eq!(fs::read(root.join(".git/read-it")).unwrap(), b"other\n");
    fs::remove_file(root.join(".git/race")).unwrap();
    let next = assert_json_exit(&check(), 0);
    assert_eq!(next["targets"][0]["checked"], 3, "{next}");
    assert!(next["targets"][0]["reused"].is_null(), "{next}");
}

#[test]
fn an_edit_between_worker_selection_and_capture_setup_refuses_the_report() {
    if guard_off() {
        return; // This fixture intercepts the user manager's capture-slice setup.
    }
    for raced in ["a.py", "b.py"] {
        let sample = fixture();
        let root = sample.dir.path();
        let source = root.join("app").join(raced);
        let edited = source.clone();
        // The edit lands while the manager makes a tool capture's slice.
        let bus = FakeSystemd::start_in(
            &sample.runtime(),
            vec![
                Rule::on("StartTransientUnit")
                    .and(|call| {
                        call.args.contains("fast-gate runner ") && call.args.contains(" tool_")
                    })
                    .before(move |_| fs::write(&edited, "changed during capture setup\n").unwrap()),
            ],
        )
        .expect("fake systemd bus");
        fs::write(root.join("app/a.py"), "edited\n").unwrap();
        // A project configuration edit exercises the separately scoped capture path.
        sample.write(PYTHON, &format!("{LINTED}\n"));
        let output = sample.run_env(
            &["run", "--only", "lint", "--delta", "HEAD", "--json"],
            &bus.env(),
        );
        let doc: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            fs::read_to_string(source).unwrap(),
            "changed during capture setup\n",
            "the fixture reached capture setup"
        );
        assert_eq!(code(&output), 3, "{raced}: {doc}");
        assert!(
            doc["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == "FG9013"),
            "{doc}"
        );
    }
}

#[test]
fn a_later_unit_cannot_invalidate_an_earlier_native_only_input() {
    let sample = fixture();
    let root = sample.dir.path();
    sample.machine("cpu=1 memory=1GiB");
    sample.write(PYTHON, &LINTED.replace("app/a.py, app/b.py", "app/*.py"));
    let second = LINTED.replace("root: app", "root: side");
    let second = second.replace("app/a.py, app/b.py", "side/a.py");
    sample.write(".fastgate/boundaries/second.yaml", &second);
    git(root, &["rm", "--cached", "-q", "app/b.py"]);
    fs::write(
        root.join(".gitignore"),
        ".git-fixture-home/\napp/b.py\nchecked-first\n",
    )
    .unwrap();
    fs::write(root.join("app/b.py"), "clean native-only input\n").unwrap();
    let marker = RUFF.replace(
        "printf '%s\\n' \"$out\"",
        "test \"$files\" = 2 && touch ../.git/checked-first\nprintf '%s\\n' \"$out\"",
    );
    fs::write(root.join("app/ruff"), marker).unwrap();
    write(root, "side/a.py", "clean\n");
    write(root, "side/ruff.toml", "");
    let second = RUFF
        .replace("a.py b.py; exit 0", "a.py; exit 0")
        .replace("echo 'ruff 0.17.6'", "test -f ../.git/checked-first || exit 4; printf 'late edit\\n' > ../app/b.py; echo 'ruff 0.17.6'");
    fs::write(root.join("side/ruff"), second).unwrap();
    git(root, &["add", "-A"]);
    git(
        root,
        &["commit", "-qm", "run the native units in a single lane"],
    );
    for dir in ["app", "side"] {
        fs::write(root.join(dir).join("ruff.toml"), "# check the full unit\n").unwrap();
    }

    let (doc, out) = sample.json(&["run", "--only", "lint", "--delta", "HEAD"]);
    assert!(root.join(".git/checked-first").is_file(), "{doc}");
    assert_eq!(
        fs::read_to_string(root.join("app/b.py")).unwrap(),
        "late edit\n"
    );
    assert_eq!(code(&out), 3, "{doc}");
    assert!(
        doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "FG9013"),
        "{doc}"
    );
}
