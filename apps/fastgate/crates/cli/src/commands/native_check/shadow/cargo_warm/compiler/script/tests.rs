use super::*;
use fastgate_observe::{
    Base, CargoScriptEpoch, CargoScriptFileWrite, Follow, Outcome, QuestionLog,
};
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};

#[test]
fn an_absent_probe_allows_the_linkers_rename_as_the_first_content_touch() {
    assert!(prove(Change::None));
}

#[test]
fn an_old_content_read_refuses_the_linked_executable() {
    assert!(!prove(Change::OldRead));
}

#[test]
fn an_unrelated_writable_mapping_cannot_publish_the_linked_executable() {
    assert!(!prove(Change::ForeignWrite));
}

enum Change {
    None,
    OldRead,
    ForeignWrite,
}

fn prove(change: Change) -> bool {
    let dir = tempfile::tempdir().unwrap();
    let root = Root::pin(dir.path()).unwrap();
    let output = root.path().join("build_script_build");
    let source = root.path().join("build_script_build.tmp");
    fs::write(&output, b"\x7fELF executable fixture").unwrap();
    fs::set_permissions(&output, fs::Permissions::from_mode(0o755)).unwrap();
    let (questions, evidence) = trace(&source, &output, change);
    let questions = QuestionLog::from_parts(
        root.path().to_owned(),
        root.path().to_owned(),
        questions,
        Vec::new(),
        0,
    )
    .with_verified_cargo_calls(vec![(1, 2)])
    .with_cargo_scripts(Some(evidence));
    let relative = output.strip_prefix(root.path()).unwrap();
    let stamp = root.stat(relative).unwrap();
    Calls::of(&questions)
        .linked_script(&output, &root, relative, stamp)
        .is_some()
}

fn trace(source: &Path, output: &Path, change: Change) -> (Vec<Question>, CargoScripts) {
    let mut probe = call(1, output, "statx", Act::Stat);
    probe.outcome = Outcome::Error("ENOENT".into());
    let mut create = call(2, source, "openat", Act::Open);
    create.flags = "O_RDWR|O_CREAT|O_EXCL".into();
    create.kernel = Some(Kernel::Path(source.to_owned()));
    let mut questions = vec![probe, create];
    if matches!(change, Change::OldRead) {
        let mut read = call(4, output, "openat", Act::Open);
        read.flags = "O_RDONLY".into();
        read.kernel = Some(Kernel::Path(output.to_owned()));
        questions.push(read);
    }
    questions.extend([
        call(5, source, "rename", Act::Change),
        call(5, output, "rename", Act::Change),
    ]);
    (questions, script(source, change))
}

fn script(source: &Path, change: Change) -> CargoScripts {
    let epoch = CargoScriptEpoch { order: 0, pid: 1 };
    let linker = CargoScriptEpoch { order: 1, pid: 2 };
    let verified = |order| CargoScriptCall {
        order,
        pid: 2,
        epoch,
        linker: Some(linker),
    };
    CargoScripts {
        calls: [2, 5].map(verified).to_vec(),
        file_writes: vec![CargoScriptFileWrite {
            start: 3,
            order: 3,
            pid: 2,
            path: source.to_owned(),
            linker: (!matches!(change, Change::ForeignWrite)).then_some(linker),
        }],
        ..CargoScripts::default()
    }
}

fn call(order: u64, path: &Path, name: &'static str, act: Act) -> Question {
    Question {
        order,
        pid: 2,
        call: name,
        act,
        base: Base::Root,
        path: PathBuf::from(path),
        follow: Follow::NoFollow,
        flags: String::new(),
        outcome: Outcome::Ok,
        kernel: None,
    }
}
