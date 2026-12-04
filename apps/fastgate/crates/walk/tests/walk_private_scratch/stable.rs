//! Recorded-command scratch that keeps the same private directory across runs.

use super::*;

fn stable_log(case: &Case, questions: Vec<Question>) -> QuestionLog {
    case.log(questions, vec![]).with_stable_scratch_evidence(
        case.scratch.clone(),
        Default::default(),
        Default::default(),
    )
}

fn listed(order: u64, dir: &Path) -> Question {
    Question {
        act: Act::List,
        base: Base::Descriptor(dir.to_owned()),
        ..change(order, "getdents64", PathBuf::new())
    }
}

#[test]
fn a_stable_private_root_keeps_the_root_listing_as_an_input() {
    let case = Case::new();
    let walks = stable_log(&case, vec![listed(1, Path::new("/"))]);
    let walked = case.replay(walks).unwrap();
    asked(walked.shape(), Root::Host, b"", Ask::LIST);
}

#[test]
fn a_stable_private_roots_parent_and_sibling_remain_ordinary_inputs() {
    let case = Case::new();
    let parent = case.scratch.parent().unwrap();
    let sibling = parent.join("sibling");
    fs::write(&sibling, "ordinary sibling\n").unwrap();
    let reads = vec![
        listed(1, parent),
        Question {
            order: 2,
            path: sibling.clone(),
            ..tmp_stat()
        },
    ];
    let walked = case.replay(stable_log(&case, reads)).unwrap();
    for (path, ask) in [(parent.to_owned(), Ask::LIST), (sibling, Ask::STAT)] {
        assert!(walked.shape().labels().any(|id| {
            let label = walked.shape().label(id);
            walked.path(&label).as_ref() == Some(&path) && walked.shape().ask(id).contains(ask)
        }));
    }
}

#[test]
fn a_stable_private_root_does_not_admit_shared_temp_listings() {
    let case = Case::new();
    for shared in [Path::new("/tmp"), Path::new("/dev/shm")] {
        let log = stable_log(&case, vec![listed(1, shared)]);
        assert!(matches!(
            case.replay(log),
            Err(Refusal::Unanswered { call: "getdents64", path, .. }) if path == shared
        ));
    }
}

#[test]
fn a_stable_roots_identity_is_retained_without_recording_its_contents() {
    let case = Case::new();
    let path = case.path("generated");
    fs::write(&path, "output\n").unwrap();
    let events = vec![
        open(1, path.clone(), path.clone(), "O_WRONLY|O_CREAT|O_EXCL"),
        open(2, path.clone(), path.clone(), "O_RDONLY"),
        listed(3, &case.scratch),
    ];
    let walked = case.replay(stable_log(&case, events)).unwrap();
    let ordinary = case.replay(case.log(vec![], vec![])).unwrap();
    assert_eq!(walked.shape(), ordinary.shape());
    assert!(walked.stable_scratch_identity().is_some());
}

#[test]
fn the_lease_root_stays_out_of_the_shape() {
    let case = Case::new();
    let log = case
        .log(vec![listed(1, &case.scratch)], vec![])
        .with_scratch_evidence(case.scratch.clone(), Default::default(), Default::default());
    let walked = case.replay(log).unwrap();
    assert!(!walked.shape().labels().any(|id| {
        let label = walked.shape().label(id);
        walked.path(&label).unwrap().starts_with(&case.scratch)
    }));
}

#[test]
fn stable_scratch_outputs_include_only_names_owned_at_retirement() {
    use fastgate_walk::{ScratchOutput, ScratchOutputKind};

    let case = Case::new();
    let kept = case.path("kept/data");
    let discarded = case.path("discarded");
    let events = vec![
        change(1, "mkdir", case.path("kept")),
        open(2, kept.clone(), kept, "O_WRONLY|O_CREAT|O_EXCL"),
        change(3, "symlink", case.path("kept/link")),
        open(
            4,
            discarded.clone(),
            discarded.clone(),
            "O_WRONLY|O_CREAT|O_EXCL",
        ),
        change(5, "unlink", discarded),
    ];
    let log = case.log(events, vec![]).with_stable_scratch_evidence(
        case.scratch.clone(),
        [(3, PathBuf::from("./data"))].into(),
        Default::default(),
    );
    let walked = case.replay(log).unwrap();
    assert_eq!(
        walked.stable_scratch_outputs().unwrap(),
        [
            ScratchOutput {
                path: "kept".into(),
                kind: ScratchOutputKind::Directory,
            },
            ScratchOutput {
                path: "kept/data".into(),
                kind: ScratchOutputKind::File,
            },
            ScratchOutput {
                path: "kept/link".into(),
                kind: ScratchOutputKind::Symlink("./data".into()),
            },
        ]
    );
    let root = fastgate_answer::Root::pin(&case.scratch).unwrap();
    let identity = walked.stable_scratch_identity().unwrap();
    assert_eq!(identity.device, root.stamp().device());
    assert_eq!(identity.inode, root.stamp().inode());
}

#[test]
fn a_stable_root_replacement_changes_the_retired_identity() {
    let case = Case::new();
    let log = stable_log(&case, vec![]);
    let before = case.replay(log.clone()).unwrap();
    let prior_mode = fs::metadata(&case.scratch).unwrap().permissions();
    fs::rename(&case.scratch, case.scratch.with_file_name("retired")).unwrap();
    fs::create_dir(&case.scratch).unwrap();
    fs::set_permissions(&case.scratch, prior_mode).unwrap();
    let after = case.replay(log).unwrap();
    assert_ne!(
        before.stable_scratch_identity(),
        after.stable_scratch_identity()
    );
    assert_eq!(before.shape(), after.shape());
}

#[test]
fn a_symlink_cannot_replace_the_retired_stable_root() {
    let case = Case::new();
    let retired = case.scratch.with_file_name("retired");
    fs::rename(&case.scratch, &retired).unwrap();
    std::os::unix::fs::symlink(retired, &case.scratch).unwrap();
    assert!(matches!(
        case.replay(stable_log(&case, vec![])),
        Err(Refusal::Unanswerable {
            field: "stable scratch identity",
            ..
        })
    ));
}
