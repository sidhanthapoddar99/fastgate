mod cargo;
mod locks;

use fastgate_observe::{Act, Base, Follow, Kernel, Outcome, Question, QuestionLog};
use fastgate_tree::{Ask, Label, Root};
use fastgate_walk::{Certified, Roots, walk};
use std::os::unix::fs::symlink;
use std::path::Path;

fn question(order: u64, path: &Path, act: Act, call: &'static str) -> Question {
    Question {
        order,
        pid: 1,
        call,
        act,
        base: Base::Root,
        path: path.to_owned(),
        follow: Follow::Follow,
        flags: "O_RDONLY".into(),
        outcome: Outcome::Ok,
        kernel: None,
    }
}

fn log(checkout: &Path, questions: Vec<Question>) -> QuestionLog {
    QuestionLog::from_parts(checkout.into(), checkout.into(), questions, Vec::new(), 0)
}

#[test]
fn an_output_symlink_read_still_asks_about_the_input_it_targets() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let input = root.join("input");
    let alias = root.join("output");
    std::fs::write(&input, b"external to the output").unwrap();
    symlink(&input, &alias).unwrap();
    let mut make = question(1, &alias, Act::Change, "symlink");
    make.follow = Follow::NoFollow;
    let mut open = question(2, &alias, Act::Open, "openat");
    open.kernel = Some(Kernel::Path(input));
    let roots = Roots::new(root).unwrap();
    let walked = walk(&[log(root, vec![make, open])], &roots, Certified::default()).unwrap();
    let label = Label::new(Root::Checkout, b"input").unwrap();
    let id = walked
        .shape()
        .find(&label)
        .expect("the symlink target is an input");
    assert!(walked.shape().ask(id).contains(Ask::READ));
}

#[test]
fn scratch_alias_cannot_hide_a_write_outside_scratch() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let scratch = root.join("target");
    std::fs::create_dir(&scratch).unwrap();
    let input = root.join("input");
    let alias = scratch.join("alias");
    std::fs::write(&input, b"updated").unwrap();
    symlink(&input, &alias).unwrap();
    let mut write = question(1, &alias, Act::Open, "openat");
    write.flags = "O_WRONLY".into();
    write.kernel = Some(Kernel::Path(input));
    let roots = Roots::new(root)
        .unwrap()
        .with_artifacts("cargo", &scratch)
        .unwrap();
    assert!(matches!(
        walk(&[log(root, vec![write])], &roots, Certified::default()),
        Err(fastgate_walk::Refusal::Changed { .. })
    ));
}

use fastgate_answer::{Coarse, Memo, NoLease, Root as Pinned, Stamp};
use fastgate_tree::{Facts, Fold, Lane, Shape};
use fastgate_walk::{Credit, RunCredit, RunStart};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

const CERTIFIED: Certified = Certified {
    portable: true,
    stable_paths: true,
};

fn settled(stamp: &Stamp) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !stamp.settled(Coarse::now()) {
        assert!(Instant::now() < deadline, "fixture stamp did not settle");
        std::thread::yield_now();
    }
}

fn snapshot(root: &Path, label: &str) -> Stamp {
    Pinned::pin(root).unwrap().stat(Path::new(label)).unwrap()
}

fn before(root: &Path, label: &str, memo: &mut Memo) {
    let pinned = Pinned::pin(root).unwrap();
    let path = Path::new(label);
    settled(&pinned.stat(path).unwrap());
    memo.record(&pinned.read(path, &NoLease).unwrap()).unwrap();
}

fn started(root: &Path) -> RunStart {
    settled(&snapshot(root, ""));
    RunStart::now().unwrap()
}

fn proof(start: RunStart, seals: &BTreeMap<Label, Stamp>) -> RunCredit<'_> {
    RunCredit {
        start,
        sealed_before: seals,
        host_before: None,
        allow_old_external: false,
    }
}

fn read(path: &Path) -> Question {
    let mut open = question(1, path, Act::Open, "openat");
    open.kernel = Some(Kernel::Path(path.to_owned()));
    open
}

fn folded(shape: &Shape, answers: &[fastgate_tree::Answer]) {
    let mut fold = Fold::portable(shape);
    assert_eq!(answers.len(), shape.label_count());
    for (id, answer) in shape.labels().zip(answers) {
        fold.answer(id, answer)
            .expect("the answer fits the question");
    }
    fold.root(&Facts::default())
        .expect("every asked name has a foldable answer");
}

#[test]
fn a_settled_existence_probe_earns_credit_without_reading_the_file() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let file = root.join("input");
    std::fs::write(&file, b"opaque").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    settled(&snapshot(root, "input"));
    let start = started(root);
    let mut probe = question(1, &file, Act::Stat, "access");
    probe.flags = "F_OK".into();
    let walked = walk(
        &[log(root, vec![probe])],
        &Roots::new(root).unwrap(),
        CERTIFIED,
    )
    .unwrap();
    let credit = walked
        .credit(proof(start, &BTreeMap::new()), &mut Memo::new(), &NoLease)
        .unwrap();
    let Credit::Credited { answers, .. } = credit else {
        panic!("expected an existence answer: {credit:?}");
    };
    folded(walked.shape(), &answers);
}

#[test]
fn a_host_setting_read_after_retirement_teaches_the_shape_without_earning_credit() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let path = Path::new("/proc/sys/vm/overcommit_memory");
    let start = started(root);
    let walked = walk(
        &[log(root, vec![read(path)])],
        &Roots::new(root).unwrap(),
        CERTIFIED,
    )
    .unwrap();
    let credit = walked
        .credit(proof(start, &BTreeMap::new()), &mut Memo::new(), &NoLease)
        .unwrap();
    let Credit::ShapeOnly { uncredited, .. } = credit else {
        panic!("the post-retirement bytes cannot span the run");
    };
    let setting = Label::new(Root::Host, b"proc/sys/vm/overcommit_memory").unwrap();
    assert!(uncredited.contains(&setting));
    for parent in [b"proc".as_slice(), b"proc/sys", b"proc/sys/vm"] {
        let label = Label::new(Root::Host, parent).unwrap();
        let id = walked.shape().find(&label).expect("traversed host parent");
        assert!(walked.shape().ask(id).is_host_pseudo_parent());
    }
}

#[test]
fn a_matching_earlier_file_stamp_gets_operational_credit_without_a_read_lease() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let input = root.join("input");
    std::fs::write(&input, b"input").unwrap();
    let mut memo = Memo::new();
    before(root, "input", &mut memo);
    let start = started(root);
    let walked = walk(
        &[log(root, vec![read(&input)])],
        &Roots::new(root).unwrap(),
        CERTIFIED,
    )
    .unwrap();
    let credit = walked
        .credit(proof(start, &BTreeMap::new()), &mut memo, &NoLease)
        .unwrap();
    let Credit::Credited {
        answers,
        lane,
        checkout,
    } = credit
    else {
        panic!("{credit:?}")
    };
    assert!(checkout.is_none());
    let Lane::Operational(reasons) = lane else {
        panic!("no lease needs weaker credit")
    };
    assert!(reasons.iter().any(|reason| reason == "no read lease"));
    folded(walked.shape(), &answers);
}

#[test]
fn a_file_written_after_start_cannot_use_its_previous_memo_entry() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let input = root.join("input");
    std::fs::write(&input, b"before").unwrap();
    let mut memo = Memo::new();
    before(root, "input", &mut memo);
    let start = started(root);
    std::fs::write(&input, b"after!").unwrap();
    let walked = walk(
        &[log(root, vec![read(&input)])],
        &Roots::new(root).unwrap(),
        CERTIFIED,
    )
    .unwrap();
    let credit = walked
        .credit(proof(start, &BTreeMap::new()), &mut memo, &NoLease)
        .unwrap();
    assert!(matches!(credit, Credit::ShapeOnly { uncredited, .. }
        if uncredited == [Label::new(Root::Checkout, b"input").unwrap()]));
}

#[test]
fn a_first_seen_toolchain_file_enrols_for_the_next_attempt_only() {
    let fixture = crate::walk::fixture();
    let checkout = fixture.path().join("checkout");
    let tool = fixture.path().join("tool");
    std::fs::create_dir(&checkout).unwrap();
    std::fs::create_dir(&tool).unwrap();
    let input = tool.join("version");
    std::fs::write(&input, b"toolchain").unwrap();
    settled(&snapshot(&tool, "version"));
    settled(&snapshot(&tool, ""));
    let roots = Roots::new(&checkout)
        .unwrap()
        .with_tool("fixture", &tool)
        .unwrap();
    let mut memo = Memo::new();
    let start = started(&checkout);
    let walked = walk(&[log(&checkout, vec![read(&input)])], &roots, CERTIFIED).unwrap();
    let credit = walked
        .credit(proof(start, &BTreeMap::new()), &mut memo, &NoLease)
        .unwrap();
    assert!(matches!(credit, Credit::ShapeOnly { uncredited, .. } if uncredited.len() == 1));
    assert_eq!(memo.len(), 1);
    let later = started(&checkout);
    let replayed = walked.credit(proof(later, &BTreeMap::new()), &mut memo, &NoLease);
    assert!(matches!(
        replayed,
        Err(fastgate_walk::Refusal::InvalidRunStart)
    ));
    let next_walk = walk(&[log(&checkout, vec![read(&input)])], &roots, CERTIFIED).unwrap();
    let next = next_walk
        .credit(proof(later, &BTreeMap::new()), &mut memo, &NoLease)
        .unwrap();
    assert!(matches!(next, Credit::Credited { .. }));
}

#[test]
fn a_missing_direct_child_uses_the_checkouts_root_stamp() {
    let fixture = crate::walk::fixture();
    let root = fixture.path();
    let mut missing = question(1, &root.join("absent"), Act::Open, "openat");
    missing.outcome = Outcome::Error("ENOENT".into());
    let start = started(root);
    let roots = Roots::new(root).unwrap();
    let log = log(root, vec![missing]);
    let mut memo = Memo::new();
    let walked = walk(std::slice::from_ref(&log), &roots, CERTIFIED).unwrap();
    let credit = walked
        .credit(proof(start, &BTreeMap::new()), &mut memo, &NoLease)
        .unwrap();
    assert!(matches!(credit, Credit::Credited { .. }));
    std::fs::write(root.join("sibling"), b"changed the lookup directory").unwrap();
    let walked = walk(&[log], &roots, CERTIFIED).unwrap();
    let credit = walked
        .credit(proof(start, &BTreeMap::new()), &mut memo, &NoLease)
        .unwrap();
    assert!(matches!(credit, Credit::ShapeOnly { uncredited, .. } if uncredited.len() == 2));
}

#[test]
fn an_empty_log_cannot_teach_or_credit_a_shape() {
    let fixture = crate::walk::fixture();
    let roots = Roots::new(fixture.path()).unwrap();
    assert!(matches!(
        walk(&[], &roots, CERTIFIED),
        Err(fastgate_walk::Refusal::NoQuestions)
    ));
}
