use crate::walk::{asked, fixture};
use fastgate_observe::{Act, Base, ColdCargoMount, Follow, Kernel, Outcome, Question, QuestionLog};
use fastgate_tree::{Ask, Label, Root};
use fastgate_walk::{CargoScratch, Certified, Refusal, Roots, Walked, walk, walk_with_scratch};
use std::{
    collections::BTreeMap,
    fs,
    os::unix::fs::{DirBuilderExt, symlink},
    path::{Path, PathBuf},
};

fn replay(checkout: &Path, path: &Path, magic: u64, flags: u64) -> Result<Walked, Refusal> {
    let question = filesystem(path, magic, flags);
    let log = QuestionLog::from_parts(checkout.into(), checkout.into(), vec![question], vec![], 0);
    walk(&[log], &Roots::new(checkout).unwrap(), Certified::default())
}

fn filesystem(path: &Path, magic: u64, flags: u64) -> Question {
    Question {
        order: 0,
        pid: 1,
        call: "statfs",
        act: Act::FileSystem,
        base: Base::Root,
        path: path.to_owned(),
        follow: Follow::Follow,
        flags: String::new(),
        outcome: Outcome::Ok,
        kernel: Some(Kernel::FileSystem { magic, flags }),
    }
}

#[test]
fn verified_cargo_statfs_records_a_kind_question_on_the_exact_path() {
    let root = fixture();
    let lock = root.path().join("Cargo.lock");
    std::fs::write(&lock, b"lock").unwrap();
    let fs = rustix::fs::statfs(&lock).unwrap();
    let walked = replay(root.path(), &lock, fs.f_type as u64, fs.f_flags as u64).unwrap();
    let id = asked(
        walked.shape(),
        Root::Checkout,
        b"Cargo.lock",
        Ask::FILESYSTEM_KIND,
    );
    assert_eq!(walked.shape().ask(id), Ask::FILESYSTEM_KIND);
}

#[test]
fn cargo_statfs_rejects_a_different_answer_or_a_redirected_path() {
    let root = fixture();
    let lock = root.path().join("Cargo.lock");
    std::fs::write(&lock, b"lock").unwrap();
    let fs = rustix::fs::statfs(&lock).unwrap();
    let (magic, flags) = (fs.f_type as u64, fs.f_flags as u64);
    assert!(replay(root.path(), &lock, magic ^ 1, flags).is_err());
    assert!(replay(root.path(), &lock, magic, flags ^ 1).is_err());
    let alias = root.path().join("alias");
    std::os::unix::fs::symlink("Cargo.lock", &alias).unwrap();
    assert!(replay(root.path(), &alias, magic, flags).is_err());
}

struct ColdFixture {
    checkout: tempfile::TempDir,
    target: PathBuf,
    mount: ColdCargoMount,
}

impl ColdFixture {
    fn new() -> Self {
        let checkout = fixture();
        let anchor = checkout.path().join("lint");
        let target = anchor.join("rust-checkout-0123456789abcdef0123456789abcdef");
        fs::DirBuilder::new().mode(0o700).create(&anchor).unwrap();
        let mut mount = ColdCargoMount::create(&target, "debug").unwrap();
        mount.record_call(0, 1);
        Self {
            checkout,
            target,
            mount,
        }
    }

    fn log(&self, path: &Path, extra: Option<Question>) -> QuestionLog {
        let fs = rustix::fs::statfs(path).unwrap();
        let mut questions = vec![filesystem(path, fs.f_type as u64, fs.f_flags as u64)];
        questions.extend(extra);
        QuestionLog::from_parts(
            self.checkout.path().into(),
            self.checkout.path().into(),
            questions,
            vec![],
            0,
        )
        .with_verified_cargo_calls(vec![(0, 1)])
        .with_cold_cargo_mount(Some(self.mount.clone()))
    }

    fn walk(&self, log: QuestionLog) -> Result<Walked, Refusal> {
        let checkout = self.checkout.path();
        let roots = Roots::new(checkout)
            .unwrap()
            .with_artifacts("cargo", &self.target)
            .unwrap();
        let cargo = CargoScratch {
            workspace: checkout,
            artifacts: &BTreeMap::new(),
        };
        walk_with_scratch(&[log], &roots, Certified::default(), Some(cargo))
    }
}

#[test]
fn an_exact_cold_build_lock_statfs_binds_its_cache_mount_but_keeps_metadata() {
    let run = ColdFixture::new();
    let debug = run.target.join("debug");
    fs::create_dir(&debug).unwrap();
    let lock = debug.join(".cargo-build-lock");
    fs::write(&lock, []).unwrap();
    let metadata = Question {
        order: 1,
        call: "statx",
        act: Act::Stat,
        kernel: None,
        ..filesystem(&debug, 0, 0)
    };
    let walked = run.walk(run.log(&lock, Some(metadata))).unwrap();
    asked(
        walked.shape(),
        Root::Checkout,
        b"lint",
        Ask::FILESYSTEM_KIND,
    );
    let artifact = Root::artifact("cargo").unwrap();
    asked(walked.shape(), artifact.clone(), b"debug", Ask::STAT);
    assert!(!walked.cold_cargo_root());
    let exact_name = Label::new(artifact, b"debug/.cargo-build-lock").unwrap();
    assert!(walked.shape().find(&exact_name).is_none());
}

#[test]
fn a_replaced_cold_target_refuses_the_cached_mount_witness() {
    let run = ColdFixture::new();
    let log = run.log(&run.target, None);
    let saved = run.target.with_extension("saved");
    fs::rename(&run.target, &saved).unwrap();
    fs::create_dir(&run.target).unwrap();
    assert!(matches!(run.walk(log), Err(Refusal::Moved { .. })));
}

#[test]
fn a_link_in_the_cold_target_cannot_substitute_for_the_proved_profile() {
    let run = ColdFixture::new();
    let path = run.target.join("debug");
    fs::create_dir(&path).unwrap();
    let log = run.log(&path, None);
    let saved = run.target.join("saved");
    fs::rename(&path, &saved).unwrap();
    symlink(&saved, &path).unwrap();
    assert!(run.walk(log).is_err());
}

#[test]
fn a_typed_cold_mount_does_not_bind_the_producing_checkout() {
    let run = ColdFixture::new();
    let walked = run.walk(run.log(&run.target, None)).unwrap();
    asked(
        walked.shape(),
        Root::Checkout,
        b"lint",
        Ask::FILESYSTEM_KIND,
    );
    assert!(walked.cold_cargo_root());
    assert!(
        !walked
            .shape()
            .roots()
            .iter()
            .any(|root| matches!(root, Root::Artifact(_)))
    );
}
