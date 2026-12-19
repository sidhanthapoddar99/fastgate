use super::*;
use serde_json::json;
use std::fs;

/// Every file a test writes is older than this.
const LATER: (i64, i64) = (i64::MAX, 0);

fn write(root: &Path, name: &str, text: &str) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// A one-package workspace at `root` and Cargo's answer for it.
fn workspace(root: &Path) -> Metadata {
    write(root, "Cargo.toml", "[package]\nname = 'a'\n");
    write(root, "src/lib.rs", "");
    let answer = json!({
        "workspace_root": root,
        "workspace_members": ["a"],
        "workspace_default_members": ["a"],
        "packages": [{
            "id": "a",
            "name": "a",
            "version": "0.1.0",
            "manifest_path": root.join("Cargo.toml"),
            "dependencies": [],
            "targets": [{ "src_path": root.join("src/lib.rs"), "name": "a", "kind": ["lib"] }],
        }],
        "resolve": null,
    });
    serde_json::from_value(answer).unwrap()
}

/// The question `key` of a process that keeps its answers in `kept`, with Cargo saying `cargo`
/// and a call made after `before`.
fn question(key: &str, cargo: &str, kept: &Path, before: (i64, i64)) -> Question {
    Question {
        key: key.into(),
        cargo: cargo.into(),
        configs: proof::Stamps::new(),
        before,
        kept: Some(kept.to_owned()),
    }
}

#[test]
fn a_later_command_takes_a_kept_answer_while_every_file_it_rests_on_stands() {
    let dir = tempfile::tempdir().unwrap();
    let (root, kept) = (dir.path().join("w"), dir.path().join("kept"));
    let answer = workspace(&root);
    question("k", "cargo 1", &kept, LATER).remember(&answer);
    let later = question("k", "cargo 1", &kept, LATER);
    let taken: Metadata = later.recall().expect("the kept answer");
    assert_eq!(taken.packages[0].name, "a");
    // A file that no target is made of changes nothing Cargo says.
    write(&root, "src/other.rs", "pub fn other() {}\n");
    assert!(later.recall::<Metadata>().is_some());
}

#[test]
fn any_change_cargo_could_see_asks_cargo_again() {
    let dir = tempfile::tempdir().unwrap();
    let (root, kept) = (dir.path().join("w"), dir.path().join("kept"));
    let answer = workspace(&root);
    question("k", "cargo 1", &kept, LATER).remember(&answer);
    let same = || question("k", "cargo 1", &kept, LATER);
    assert!(same().recall::<Metadata>().is_some());
    assert!(
        question("other", "cargo 1", &kept, LATER)
            .recall::<Metadata>()
            .is_none()
    );
    assert!(
        question("k", "cargo 2", &kept, LATER)
            .recall::<Metadata>()
            .is_none()
    );
    write(&root, "tests/it.rs", "");
    assert!(same().recall::<Metadata>().is_none(), "a new target");
    fs::remove_file(root.join("tests/it.rs")).unwrap();
    assert!(same().recall::<Metadata>().is_some());
    write(
        &root,
        "Cargo.toml",
        "[package]\nname = 'a'\nversion = '0.2.0'\n",
    );
    assert!(same().recall::<Metadata>().is_none(), "an edited manifest");
}

#[test]
fn an_answer_whose_files_are_newer_than_the_question_is_never_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (root, kept) = (dir.path().join("w"), dir.path().join("kept"));
    let answer = workspace(&root);
    // The files were written after this question began, so Cargo may have read them earlier.
    question("k", "cargo 1", &kept, (0, 0)).remember(&answer);
    assert!(!kept.exists());
    assert!(
        question("k", "cargo 1", &kept, LATER)
            .recall::<Metadata>()
            .is_none()
    );
}

#[test]
fn a_kept_answer_with_another_proof_or_none_proves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (root, kept) = (dir.path().join("w"), dir.path().join("kept"));
    let answer = workspace(&root);
    let first = question("k", "cargo 1", &kept, LATER);
    first.remember(&answer);
    let path = first.on_disk().unwrap();
    let mut stored: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    stored["proof"] = json!("0".repeat(64));
    fs::write(&path, serde_json::to_vec(&stored).unwrap()).unwrap();
    assert!(first.recall::<Metadata>().is_none());
    fs::write(&path, b"not json").unwrap();
    assert!(first.recall::<Metadata>().is_none());
}

#[test]
fn a_process_that_keeps_nothing_on_disk_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("w");
    let answer = workspace(&root);
    let mut alone = question("k", "cargo 1", dir.path(), LATER);
    alone.kept = None;
    alone.remember(&answer);
    assert!(alone.recall::<Metadata>().is_none());
    assert_eq!(
        fs::read_dir(dir.path()).unwrap().count(),
        1,
        "only the workspace"
    );
}

#[cfg(unix)]
#[test]
fn a_missing_initial_answer_keeps_the_bounded_cargo_probe() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = &dir.path().canonicalize().unwrap();
    write(
        root,
        "cargo",
        "#!/bin/sh\n[ \"$1\" = -vV ] && echo fallback\n",
    );
    fs::set_permissions(root.join("cargo"), fs::Permissions::from_mode(0o700)).unwrap();
    let env = BTreeMap::from([
        ("PATH".to_owned(), root.as_os_str().to_owned()),
        ("CARGO_HOME".to_owned(), root.join("home").into_os_string()),
    ]);
    let question =
        Question::keyed("k".into(), root, env, Duration::from_secs(5), |_| None).unwrap();
    assert_eq!(question.cargo.trim(), "fallback");
}
