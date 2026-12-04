use fastgate_answer::{Coarse, Memo, NoLease, Root as Pinned};
use fastgate_home::{Home, Located, Source};
use fastgate_observe::{Act, Base, Follow, Kernel, Outcome as Recorded, Question, QuestionLog};
use fastgate_passes::{Checkout, Found, Miss, SealRead, Store};
use fastgate_reuse::{
    Attempt, Completed, Disposition, Lookup, Outcome, PassDetails, ProducerCheckout, TreeSigner,
    Unit, Verdict, Writer, validate_batch,
};
use fastgate_tree::{Check, Counts, Coverage, Digest, Facts, Label, Root};
use fastgate_walk::{Certified, Enrolment, Refusal, Roots, Walked, walk};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[path = "attempt/capacity.rs"]
mod capacity;
#[path = "attempt/cargo.rs"]
mod cargo;
#[path = "attempt/cross_clean.rs"]
mod cross_clean;
#[path = "attempt/evidence.rs"]
mod evidence;
#[path = "attempt/speculative.rs"]
mod speculative;

struct Fixture {
    _dir: tempfile::TempDir,
    store: Store,
    checkout: Checkout,
    roots: Roots,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let project = dir.path().join("checkout");
        let tree = dir.path().join("tree");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&tree).unwrap();
        std::fs::write(project.join("input"), b"checked contents").unwrap();
        let home = Home::open(&Located {
            path: dir.path().join("home"),
            source: Source::Variable,
        })
        .unwrap();
        let store =
            Store::open_at(&tree, Arc::new(TreeSigner::new(home.case_keys().unwrap()))).unwrap();
        let checkout = Checkout::of(&project).unwrap();
        let roots = Roots::new(checkout.path()).unwrap();
        settled(&checkout, "");
        settled(&checkout, "input");
        Self {
            _dir: dir,
            store,
            checkout,
            roots,
        }
    }

    fn writer(&self) -> Writer<'_> {
        Writer::new(&self.store, &self.checkout)
    }

    fn begin<'s>(&self, writer: &Writer<'s>, weak: &Digest, memo: &mut Memo) -> Attempt<'s> {
        let enrolment = Enrolment {
            tracked: &["input".into()],
            ..Enrolment::default()
        };
        writer
            .begin(weak, &self.roots, enrolment, memo, &NoLease)
            .unwrap()
    }

    fn walk(&self) -> Walked {
        read_walk(&self.roots, self.checkout.path().join("input"))
    }
}

fn settled(checkout: &Checkout, relative: &str) {
    let root = Pinned::pin(checkout.path()).unwrap();
    let stamp = root.stat(Path::new(relative)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while !stamp.settled(Coarse::now()) {
        assert!(Instant::now() < deadline, "fixture stamp did not settle");
        std::thread::yield_now();
    }
}

fn read_walk(roots: &Roots, path: PathBuf) -> Walked {
    let question = Question {
        order: 1,
        pid: 1,
        call: "openat",
        act: Act::Open,
        base: Base::Root,
        path: path.clone(),
        follow: Follow::Follow,
        flags: "O_RDONLY".into(),
        outcome: Recorded::Ok,
        kernel: Some(Kernel::Path(path)),
    };
    let root = roots.checkout();
    let log = QuestionLog::from_parts(root.into(), root.into(), vec![question], vec![], 0);
    walk(
        &[log],
        roots,
        Certified {
            portable: true,
            stable_paths: true,
        },
    )
    .unwrap()
}

fn complete<'a>(walk: &'a Walked, facts: &'a Facts, verdict: Verdict<'a>) -> Outcome<'a> {
    Outcome::Completed(Completed {
        walk: Ok(walk),
        witness: &[],
        facts,
        verdict,
        allow_old_external: false,
    })
}

fn passed(coverage: &Coverage) -> Verdict<'_> {
    let now = u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap();
    Verdict::Passed(PassDetails {
        coverage,
        counts: Counts {
            files: 1,
            checked: 1,
            ..Counts::default()
        },
        run: "fixture",
        started_ms: now,
        finished_ms: now,
        version: Some("fixture v1"),
    })
}

fn coverage() -> Coverage {
    let mut coverage = Coverage::new();
    let check = Check::new("fixture", "check", "lint").unwrap();
    coverage
        .cover(&check, Label::new(Root::Checkout, b"input").unwrap())
        .unwrap();
    coverage
}

fn passing(fixture: &Fixture, writer: &mut Writer<'_>, weak: &Digest, memo: &mut Memo) -> Digest {
    let attempt = fixture.begin(writer, weak, memo);
    let evidence = fixture.walk();
    let finished = attempt
        .prepare(
            complete(&evidence, &Facts::new(), passed(&coverage())),
            memo,
            &NoLease,
        )
        .unwrap();
    let Disposition::Pass(key) = writer.push(finished).unwrap() else {
        panic!("expected a pass")
    };
    key
}

#[test]
fn one_writer_publishes_both_passes_before_resolving_their_attempts() {
    let fixture = Fixture::new();
    let (one, two) = (Digest::of(b"one"), Digest::of(b"two"));
    let mut writer = fixture.writer();
    let mut memo = Memo::new();
    let first = passing(&fixture, &mut writer, &one, &mut memo);
    let second = passing(&fixture, &mut writer, &two, &mut memo);
    assert!(!fixture.store.attempts(&one).unwrap().is_resolved());
    assert!(!fixture.store.attempts(&two).unwrap().is_resolved());
    assert!(fixture.store.segments().unwrap().is_empty());
    assert!(matches!(
        fixture.store.read_seal(&fixture.checkout).unwrap(),
        SealRead::Absent
    ));
    assert!(writer.publish().unwrap().is_some());
    assert!(fixture.store.attempts(&one).unwrap().is_resolved());
    assert!(fixture.store.attempts(&two).unwrap().is_resolved());
    assert_published(&fixture, &[first, second]);
}

#[test]
fn a_writer_signs_the_checkout_that_produced_its_pass() {
    let fixture = Fixture::new();
    let weak = Digest::of(b"recorded producer");
    let mut writer = fixture.writer();
    let key = passing(&fixture, &mut writer, &weak, &mut Memo::new());
    writer.publish().unwrap();
    let segments = fixture.store.segments().unwrap();
    let Found::Pass(pass) = segments.pass(&key).unwrap() else {
        panic!("expected the writer's authenticated pass");
    };
    let producer = Digest::of(&fixture.checkout.identity());
    assert_eq!(pass.record.producer_checkout, Some(producer));

    let other = fixture._dir.path().join("other");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("input"), b"checked contents").unwrap();
    let other = Checkout::of(&other).unwrap();
    settled(&other, "");
    settled(&other, "input");
    let other_roots = Roots::new(other.path()).unwrap();
    let facts = Facts::new();
    let units = [Unit {
        weak,
        facts: &facts,
    }];
    for (checkout, roots, expected) in [
        (&fixture.checkout, &fixture.roots, ProducerCheckout::Same),
        (&other, &other_roots, ProducerCheckout::Other),
    ] {
        let result = validate_batch(&fixture.store, checkout, roots, &units, 1).unwrap();
        let Lookup::Hit(hit) = &result.units[0] else {
            panic!("expected the same pass from both checkouts: {result:?}");
        };
        assert_eq!(hit.record.key, key);
        assert_eq!(hit.producer_checkout, expected);
    }
}

fn assert_published(fixture: &Fixture, keys: &[Digest]) {
    let segments = fixture.store.segments().unwrap();
    assert_eq!(segments.len(), 1);
    for key in keys {
        assert!(matches!(segments.pass(key).unwrap(), Found::Pass(_)));
    }
    assert!(matches!(
        fixture.store.read_seal(&fixture.checkout).unwrap(),
        SealRead::Found(_)
    ));
}

#[test]
fn a_keyed_failure_refuses_an_older_pass_before_the_attempt_ends() {
    let fixture = Fixture::new();
    let weak = Digest::of(b"checked");
    let mut memo = Memo::new();
    let mut writer = fixture.writer();
    let key = passing(&fixture, &mut writer, &weak, &mut memo);
    writer.publish().unwrap();
    let mut writer = fixture.writer();
    let attempt = fixture.begin(&writer, &weak, &mut memo);
    let walked = fixture.walk();
    let finished = attempt
        .prepare(
            complete(&walked, &Facts::new(), Verdict::Failed),
            &mut memo,
            &NoLease,
        )
        .unwrap();
    assert!(fixture.store.is_refused(&key).unwrap());
    assert!(!fixture.store.attempts(&weak).unwrap().is_resolved());
    assert_eq!(writer.push(finished).unwrap(), Disposition::Refused(key));
    writer.publish().unwrap();
    assert!(fixture.store.attempts(&weak).unwrap().is_resolved());
    assert_eq!(
        fixture.store.segments().unwrap().pass(&key).unwrap(),
        Found::Miss(Miss::Refused)
    );
}

#[test]
fn a_failure_without_a_key_quarantines_the_recipe_before_the_end() {
    let fixture = Fixture::new();
    let weak = Digest::of(b"checked");
    let mut writer = fixture.writer();
    let mut memo = Memo::new();
    let key = passing(&fixture, &mut writer, &weak, &mut memo);
    writer.publish().unwrap();
    let mut writer = fixture.writer();
    let attempt = fixture.begin(&writer, &weak, &mut memo);
    let facts = Facts::new();
    let outcome = Outcome::Completed(Completed {
        walk: Err(&Refusal::NoQuestions),
        witness: &[],
        facts: &facts,
        verdict: Verdict::Failed,
        allow_old_external: false,
    });
    let finished = attempt.prepare(outcome, &mut memo, &NoLease).unwrap();
    assert!(fixture.store.is_quarantined(&weak).unwrap());
    assert!(!fixture.store.attempts(&weak).unwrap().is_resolved());
    assert!(matches!(
        writer.push(finished).unwrap(),
        Disposition::Quarantined(_)
    ));
    assert!(writer.publish().unwrap().is_none());
    assert!(fixture.store.attempts(&weak).unwrap().is_resolved());
    assert_eq!(
        fixture.store.segments().unwrap().pass(&key).unwrap(),
        Found::Miss(Miss::Quarantined)
    );
}

#[test]
fn a_failed_sample_refuses_its_recipe_without_optional_trace_evidence() {
    let fixture = Fixture::new();
    let weak = Digest::of(b"sampled file");
    let mut writer = fixture.writer();
    let mut memo = Memo::new();
    let key = passing(&fixture, &mut writer, &weak, &mut memo);
    writer.publish().unwrap();

    let writer = fixture.writer();
    let attempt = fixture.begin(&writer, &weak, &mut memo);
    attempt.refuse_retired_sample().unwrap();
    assert!(fixture.store.attempts(&weak).unwrap().is_resolved());
    assert_eq!(
        fixture.store.segments().unwrap().pass(&key).unwrap(),
        Found::Miss(Miss::Quarantined)
    );
}

#[test]
fn cancellation_partial_and_unretired_runs_close_without_a_segment_or_seal() {
    let fixture = Fixture::new();
    let mut writer = fixture.writer();
    let mut memo = Memo::new();
    let outcomes = [
        (Outcome::Cancelled, Disposition::Cancelled),
        (Outcome::Partial, Disposition::Partial),
        (Outcome::Unretired, Disposition::Unretired),
    ];
    let weak = Digest::of(b"incomplete");
    for (outcome, expected) in outcomes {
        let attempt = fixture.begin(&writer, &weak, &mut memo);
        let finished = attempt.prepare(outcome, &mut memo, &NoLease).unwrap();
        assert_eq!(writer.push(finished).unwrap(), expected);
    }
    assert_eq!(fixture.store.attempts(&weak).unwrap().unresolved(), 3);
    assert!(writer.publish().unwrap().is_none());
    assert!(fixture.store.attempts(&weak).unwrap().is_resolved());
    assert!(fixture.store.segments().unwrap().is_empty());
    assert!(matches!(
        fixture.store.read_seal(&fixture.checkout).unwrap(),
        SealRead::Absent
    ));
}
