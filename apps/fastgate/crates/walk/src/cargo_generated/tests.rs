mod aliases;
mod kind_probes;
mod lifetime;
mod overwrite;
mod parent_walk;
mod replacement;
mod written;

use super::*;
use fastgate_observe::{Act, Base, Follow, Kernel, Outcome};
use rustix::fs::{CWD, Mode, mkfifoat};
use std::fs;
use std::path::PathBuf;

struct Build {
    _tmp: tempfile::TempDir,
    target: PathBuf,
    dir: PathBuf,
    entry: PathBuf,
}

impl Build {
    fn new() -> Self {
        let temporary = tempfile::tempdir().unwrap();
        let target = temporary.path().canonicalize().unwrap().join("target");
        let dir = target.join("fingerprint");
        fs::create_dir_all(&dir).unwrap();
        let entry = dir.join("dep-lib");
        Self {
            _tmp: temporary,
            target,
            dir,
            entry,
        }
    }

    fn prove(&self, questions: &[Question]) -> CargoGeneratedOpens {
        self.prove_in_lineage(questions, &[101])
    }

    fn prove_in_lineage(&self, questions: &[Question], actors: &[u32]) -> CargoGeneratedOpens {
        let lineage = questions
            .iter()
            .filter(|call| actors.contains(&call.pid))
            .map(|call| (call.order, call.pid))
            .collect();
        let log = QuestionLog::from_parts(
            self.target.clone(),
            self.target.clone(),
            questions.to_vec(),
            Vec::new(),
            0,
        )
        .with_verified_cargo_calls(lineage);
        CargoGeneratedOpens::read(&log, &self.target)
    }

    fn mkdir(&self) -> Question {
        change(1, "mkdir", &self.dir)
    }

    fn create(&self) -> Question {
        open(2, &self.entry, "O_RDWR|O_CREAT")
    }
}

fn change(order: u64, call: &'static str, path: &Path) -> Question {
    Question {
        order,
        pid: 101,
        call,
        act: Act::Change,
        base: Base::Root,
        path: path.into(),
        follow: Follow::NoFollow,
        flags: String::new(),
        outcome: Outcome::Ok,
        kernel: None,
    }
}

fn open(order: u64, path: &Path, flags: &str) -> Question {
    Question {
        act: Act::Open,
        follow: Follow::Follow,
        flags: flags.into(),
        kernel: Some(Kernel::Path(path.into())),
        ..change(order, "openat", path)
    }
}

#[test]
fn a_cargo_create_then_reread_in_a_new_directory_proves_both_opens() {
    let build = Build::new();
    fs::write(&build.entry, "fingerprint").unwrap();
    let create = build.create();
    let read = open(3, &build.entry, "O_RDONLY");
    let proof = build.prove(&[build.mkdir(), create.clone(), read.clone()]);
    assert!(proof.proves(&create));
    assert!(proof.proves(&read));
}

#[test]
fn a_write_only_create_can_supply_a_later_read_in_a_new_directory() {
    let build = Build::new();
    fs::write(&build.entry, "fingerprint").unwrap();
    let create = open(2, &build.entry, "O_WRONLY|O_CREAT|O_TRUNC");
    let read = open(3, &build.entry, "O_RDONLY");
    let proof = build.prove(&[build.mkdir(), create.clone(), read.clone()]);
    assert!(proof.proves(&create));
    assert!(proof.proves(&read));
}

#[test]
fn a_generated_file_removed_by_its_producer_still_had_a_regular_generation() {
    let build = Build::new();
    let create = build.create();
    let read = open(3, &build.entry, "O_RDONLY");
    let delete = change(4, "unlinkat", &build.entry);
    let proof = build.prove(&[build.mkdir(), create.clone(), read.clone(), delete]);
    assert!(proof.proves(&create));
    assert!(proof.proves(&read));
}

#[test]
fn an_existing_directory_proves_no_nonexclusive_creation() {
    let build = Build::new();
    fs::write(&build.entry, "prior fingerprint").unwrap();
    let create = build.create();
    let mut mkdir = build.mkdir();
    mkdir.outcome = Outcome::Error("EEXIST".into());
    let proof = build.prove(&[mkdir, create.clone()]);
    assert!(!proof.proves(&create));
}

#[test]
fn a_fifo_in_a_new_directory_is_not_a_regular_generation() {
    let build = Build::new();
    mkfifoat(CWD, &build.entry, Mode::RUSR | Mode::WUSR).unwrap();
    let create = build.create();
    let proof = build.prove(&[build.mkdir(), create.clone()]);
    assert!(!proof.proves(&create));
}

#[test]
fn a_foreign_link_in_a_new_directory_is_not_a_regular_generation() {
    let build = Build::new();
    let outside = build.target.join("outside");
    fs::write(&outside, "old fingerprint").unwrap();
    fs::hard_link(&outside, &build.entry).unwrap();
    fs::remove_file(&outside).unwrap();
    let from = change(2, "linkat", &outside);
    let to = change(2, "linkat", &build.entry);
    let create = open(3, &build.entry, "O_RDWR|O_CREAT");
    let proof = build.prove(&[build.mkdir(), from, to, create.clone()]);
    assert!(!proof.proves(&create));
}

#[test]
fn a_unique_unchanged_directory_can_prove_creation_in_another_task() {
    let build = Build::new();
    fs::write(&build.entry, "fingerprint").unwrap();
    let mut create = build.create();
    create.pid += 1;
    assert!(
        build
            .prove_in_lineage(&[build.mkdir(), create.clone()], &[101, 102])
            .proves(&create)
    );
}

#[test]
fn a_cross_task_parent_replacement_cannot_prove_nonexclusive_creation() {
    let build = Build::new();
    fs::write(&build.entry, "fingerprint").unwrap();
    let older_directory_removed = change(1, "rmdir", &build.dir);
    let mut mkdir = build.mkdir();
    mkdir.order = 2;
    let mut create = open(3, &build.entry, "O_RDWR|O_CREAT");
    create.pid += 1;
    assert!(
        !build
            .prove(&[older_directory_removed, mkdir, create.clone()])
            .proves(&create)
    );
}

#[test]
fn a_late_competing_mutation_cannot_become_a_generated_file() {
    let build = Build::new();
    fs::write(&build.entry, "foreign inode").unwrap();
    let mut create = build.create();
    create.pid += 1;
    let foreign = change(3, "mknodat", &build.entry);
    assert!(
        !build
            .prove(&[build.mkdir(), create.clone(), foreign])
            .proves(&create)
    );
}

#[test]
fn renaming_a_proved_generation_then_opening_it_from_another_task() {
    let build = Build::new();
    let destination = build.dir.join("renamed");
    fs::write(&destination, "fresh result").unwrap();
    let create = build.create();
    let from = change(3, "rename", &build.entry);
    let to = change(3, "rename", &destination);
    let mut read = open(4, &destination, "O_RDONLY");
    read.pid += 1;
    let proof = build.prove_in_lineage(
        &[build.mkdir(), create.clone(), from, to, read.clone()],
        &[101, 102],
    );
    assert_eq!(proof.witness(&create), Some(None));
    assert!(proof.witness(&read).flatten().is_some());
}

#[test]
fn a_retired_temporary_directory_preserves_a_renamed_generation() {
    let build = Build::new();
    let temporary = build.dir.join("rmeta");
    let source = temporary.join("full.rmeta");
    let destination = build.dir.join("lib.rmeta");
    fs::write(&destination, "fresh result").unwrap();
    let create_dir = change(2, "mkdirat", &temporary);
    let create = open(3, &source, "O_RDWR|O_CREAT|O_TRUNC");
    let from = change(4, "renameat", &source);
    let to = change(4, "renameat", &destination);
    let mut retire = change(5, "unlinkat", &temporary);
    retire.flags = "AT_REMOVEDIR".into();
    let read = open(6, &destination, "O_RDONLY");
    let proof = build.prove(&[
        build.mkdir(),
        create_dir,
        create.clone(),
        from.clone(),
        to.clone(),
        retire,
        read.clone(),
    ]);
    assert!(proof.replayed_lookup(&from));
    assert!(proof.replayed_lookup(&to));
    assert_eq!(proof.witness(&create), Some(None));
    assert!(proof.witness(&read).flatten().is_some());
}

#[test]
fn another_task_cannot_credit_a_read_from_a_prior_parent_generation() {
    let build = Build::new();
    fs::write(&build.entry, "new fingerprint").unwrap();
    let old_file = change(1, "unlink", &build.entry);
    let old_directory = change(2, "rmdir", &build.dir);
    let mkdir = change(3, "mkdir", &build.dir);
    let create = open(4, &build.entry, "O_RDWR|O_CREAT");
    let mut read = open(5, &build.entry, "O_RDONLY");
    read.pid += 1;
    let proof = build.prove_in_lineage(
        &[old_file, old_directory, mkdir, create.clone(), read.clone()],
        &[101, 102],
    );
    assert!(proof.proves(&create));
    assert!(!proof.proves(&read));
}

#[test]
fn an_open_miss_replays_only_the_same_tasks_later_file_creation() {
    let build = Build::new();
    fs::write(&build.entry, "produced file").unwrap();
    let mut missing = open(0, &build.entry, "O_RDONLY");
    missing.outcome = Outcome::Error("ENOENT".into());
    missing.kernel = None;
    let create = build.create();
    let complete = build.prove(&[missing.clone(), build.mkdir(), create.clone()]);
    assert!(complete.replayed_lookup(&missing));

    let mut foreign = create;
    foreign.pid += 1;
    let unrelated = build.prove(&[missing.clone(), build.mkdir(), foreign]);
    assert!(!unrelated.replayed_lookup(&missing));
}

#[test]
fn an_exclusive_create_replays_its_own_earlier_stat_miss_in_an_existing_folder() {
    let build = Build::new();
    fs::write(&build.entry, "produced file").unwrap();
    let mut missing = change(0, "statx", &build.entry);
    missing.act = Act::Stat;
    missing.outcome = Outcome::Error("ENOENT".into());
    let create = open(1, &build.entry, "O_WRONLY|O_CREAT|O_EXCL");
    let proof = build.prove(&[missing.clone(), create]);
    assert!(proof.replayed_lookup(&missing));
}

#[test]
fn competing_nonexclusive_creates_do_not_prove_which_task_saw_absence() {
    let build = Build::new();
    fs::write(&build.entry, "produced file").unwrap();
    let mut missing = open(0, &build.entry, "O_RDONLY");
    missing.outcome = Outcome::Error("ENOENT".into());
    missing.kernel = None;
    let mut competing = build.create();
    competing.order += 1;
    competing.pid += 1;
    let proof = build.prove(&[missing.clone(), build.mkdir(), build.create(), competing]);
    assert!(!proof.replayed_lookup(&missing));
}

#[test]
fn a_cargo_lookup_can_precede_another_verified_tasks_rename() {
    let build = Build::new();
    fs::write(&build.entry, "compiled metadata").unwrap();
    let (missing, calls) = cargo_rename(&build);
    let owned = build.prove_in_lineage(&calls, &[101, 102]);
    assert!(owned.replayed_lookup(&missing));

    let external = build.prove_in_lineage(&calls, &[101]);
    assert!(!external.replayed_lookup(&missing));
}

#[test]
fn a_cargo_rename_of_a_leaf_it_did_not_make_preserves_the_lookup() {
    let build = Build::new();
    fs::write(&build.entry, "foreign file").unwrap();
    let (missing, mut calls) = cargo_rename(&build);
    calls.retain(|call| call.order != 3);
    let proof = build.prove_in_lineage(&calls, &[101, 102]);
    assert!(!proof.replayed_lookup(&missing));
}

fn cargo_rename(build: &Build) -> (Question, Vec<Question>) {
    let staging = build.target.join("staging");
    let source = staging.join("full.rmeta");
    let mut missing = change(0, "statx", &build.entry);
    missing.act = Act::Stat;
    missing.outcome = Outcome::Error("ENOENT".into());
    let mut compiler = [
        change(2, "mkdir", &staging),
        open(3, &source, "O_RDWR|O_CREAT"),
        change(4, "rename", &source),
        change(4, "rename", &build.entry),
        change(5, "rmdir", &staging),
    ];
    for call in &mut compiler {
        call.pid = 102;
    }
    let mut calls = vec![missing.clone(), build.mkdir()];
    calls.extend(compiler);
    (missing, calls)
}

#[test]
fn a_renamed_inode_with_a_competing_foreign_create_cannot_explain_a_lookup() {
    let build = Build::new();
    fs::write(&build.entry, "compiled metadata").unwrap();
    let (missing, mut calls) = cargo_rename(&build);
    let source = build.target.join("staging/full.rmeta");
    for call in &mut calls {
        if call.order >= 4 {
            call.order += 1;
        }
    }
    let mut competing = open(4, &source, "O_RDWR|O_CREAT");
    competing.pid = 103;
    calls.push(competing);
    let proof = build.prove_in_lineage(&calls, &[101, 102]);
    assert!(!proof.replayed_lookup(&missing));
}

#[test]
fn a_failed_cargo_removal_can_precede_its_own_output_creation() {
    let build = Build::new();
    fs::write(&build.entry, "produced file").unwrap();
    for call in ["unlink", "rmdir"] {
        let mut failed = change(0, call, &build.entry);
        failed.outcome = Outcome::Error("ENOENT".into());
        let proof = build.prove(&[failed.clone(), build.mkdir(), build.create()]);
        assert!(proof.replayed_lookup(&failed), "{call}");
    }
}

#[test]
fn only_the_filled_name_in_a_failed_two_name_call_replays() {
    let build = Build::new();
    fs::write(&build.entry, "produced file").unwrap();
    let mut from = change(0, "rename", &build.entry);
    from.outcome = Outcome::Error("ENOENT".into());
    let mut to = from.clone();
    to.path = build.dir.join("never-created");
    let proof = build.prove(&[from.clone(), to.clone(), build.mkdir(), build.create()]);
    assert!(proof.replayed_lookup(&from));
    assert!(!proof.replayed_lookup(&to));
}

#[test]
fn a_verified_task_can_rename_another_verified_tasks_output() {
    let build = Build::new();
    fs::write(&build.entry, "compiled metadata").unwrap();
    let (missing, mut calls) = cargo_rename(&build);
    for call in calls.iter_mut().filter(|call| call.call == "rename") {
        call.pid = 103;
    }
    let owned = build.prove_in_lineage(&calls, &[101, 102, 103]);
    assert!(owned.replayed_lookup(&missing));
    let foreign = build.prove_in_lineage(&calls, &[101, 102]);
    assert!(!foreign.replayed_lookup(&missing));
}
