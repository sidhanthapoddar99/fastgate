use super::{Fixture, claim, portable, unit};
use fastgate_observe::{Act, Base, Follow, Kernel, Outcome, Question, QuestionLog};
use fastgate_tree::{Answer, Ask, Facts, Fold, Kind, Meta};
use fastgate_walk::{Certified, Seen, Walked, walk};
use std::io::Read;
use std::path::Path;

#[test]
fn entropy_reads_keep_the_same_pass() {
    let fixture = Fixture::new();
    let device = Path::new("/dev/urandom");
    let facts = Facts::new();
    let units = [unit("entropy", &facts)];
    let first = entropy_read(&fixture, device);
    let shape = first.shape();
    fixture.publish(
        shape,
        fixture.record_with_answers(shape, &units[0], portable(), answers(&first, &facts)),
    );
    let second = entropy_read(&fixture, device);
    assert_eq!(second.shape().digest(), shape.digest());
    assert_eq!(
        claim(&fixture.validate(&units).units[0]).record.shape,
        shape.digest()
    );
}

#[test]
fn a_tty_path_only_open_is_refused() {
    let fixture = Fixture::new();
    let question = open(Path::new("/dev/tty"), "O_PATH");
    let log = log(&fixture, question);
    assert!(walk(&[log], &fixture.tree.roots, Certified::default()).is_err());
}

#[test]
fn an_entropy_device_name_does_not_hide_a_regular_input() {
    let fixture = Fixture::new();
    let name = "dev/urandom";
    fixture.tree.write(name, b"first input");
    let input = fixture.tree.root.join(name);
    let log = log(&fixture, open(&input, "O_RDONLY"));
    let walked = walk(&[log], &fixture.tree.roots, Certified::default()).unwrap();
    let facts = Facts::new();
    let units = [unit("lookalike", &facts)];
    let shape = walked.shape();
    fixture.publish(shape, fixture.record(shape, &units[0], portable()));
    claim(&fixture.validate(&units).units[0]);
    fixture.tree.write(name, b"second input");
    assert!(matches!(
        fixture.validate(&units).units[0],
        fastgate_reuse::Lookup::Miss(_)
    ));
}

#[test]
fn an_entropy_lookup_must_match_the_kernel_open() {
    let fixture = Fixture::new();
    let mut question = open(Path::new("/dev/urandom"), "O_RDONLY");
    question.kernel = Some(Kernel::Path("/dev/zero".into()));
    let log = log(&fixture, question);
    assert!(matches!(
        walk(&[log], &fixture.tree.roots, Certified::default()),
        Err(fastgate_walk::Refusal::KernelName { .. })
    ));
}

fn entropy_read(fixture: &Fixture, device: &Path) -> Walked {
    let mut bytes = [0; 16];
    std::fs::File::open(device)
        .unwrap()
        .read_exact(&mut bytes)
        .unwrap();
    walk(
        &[log(fixture, open(device, "O_RDONLY|O_CLOEXEC"))],
        &fixture.tree.roots,
        Certified::default(),
    )
    .expect("entropy has no content dependency")
}

fn log(fixture: &Fixture, question: Question) -> QuestionLog {
    QuestionLog::from_parts(
        fixture.tree.root.clone(),
        fixture.tree.root.clone(),
        vec![question],
        Vec::new(),
        0,
    )
}

fn open(path: &Path, flags: &str) -> Question {
    Question {
        order: 0,
        pid: 1,
        call: "openat",
        act: Act::Open,
        base: Base::Root,
        path: path.to_owned(),
        follow: Follow::Follow,
        flags: flags.to_owned(),
        outcome: Outcome::Ok,
        kernel: Some(Kernel::Path(path.to_owned())),
    }
}

fn answers(walked: &Walked, facts: &Facts) -> fastgate_tree::Digest {
    let shape = walked.shape();
    let mut fold = Fold::portable(shape);
    for id in shape.labels() {
        let label = shape.label(id);
        let ask = shape.ask(id);
        let Seen::Present(present) = walked.seen(&label).unwrap() else {
            panic!("the device and all its parents should be present");
        };
        let stamp = present.stamp();
        let mut answer = if walked.path(&label).unwrap() == Path::new("/dev/urandom") {
            assert_eq!(ask, Ask::READ);
            fastgate_tree::Object::new(Kind::CharDevice)
        } else {
            fastgate_tree::Object::new(Kind::Directory)
        };
        if ask.intersects(Ask::READ | Ask::STAT) {
            answer.meta = Some(Meta {
                mode: stamp.mode() as u16,
                uid: stamp.uid(),
                gid: stamp.gid(),
            });
        }
        fold.answer(id, &Answer::present(answer)).unwrap();
    }
    fold.root(facts).unwrap()
}
