//! Files that change while a lint runs.

use super::{LINTED, PYTHON, RUFF, fixture};
use crate::common::{code, git, guard_off, write};
use fastgate_fake_systemd::{FakeSystemd, Rule};
use std::fs;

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
        let output = sample.run_env(&["lint", "--json"], &bus.env());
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

    let (doc, out) = sample.json(&["lint"]);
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
