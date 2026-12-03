use super::*;
use fastgate_answer::NoLease;
use fastgate_observe::{Act, Base, Follow, Outcome, Question, QuestionLog};

#[test]
fn shared_temp_credit_requires_a_prelaunch_anchor_even_when_the_walk_saw_it() {
    let checkout = Path::new(env!("CARGO_MANIFEST_DIR"));
    let roots = crate::Roots::new(checkout).unwrap();
    let log = temp_log(checkout);
    let walk = || {
        crate::walk(
            std::slice::from_ref(&log),
            &roots,
            crate::Certified::default(),
        )
        .unwrap()
    };
    let before = walk();
    let anchor = Label::new(Root::Host, b"tmp").unwrap();
    let id = before.shape().find(&anchor).expect("the walk entered /tmp");
    assert_eq!(before.shape().ask(id), Ask::ENTER);
    let stamps = sealed_non_temp(&before, &anchor);
    let mut memo = Memo::default();
    let enrolment = crate::Enrolment {
        candidates: &[before.shape()],
        ..crate::Enrolment::default()
    };
    let host = crate::enrol_reads(&roots, enrolment, &mut memo, &NoLease).unwrap();
    let mut start = RunStart::now().unwrap();
    // No ctime is settled at this artificial sample. Only the pre-launch anchor
    // and the ordinary pre-launch stamps can prove these answers.
    start.coarse = Coarse::from_nanos(i64::MIN);
    let walked = walk();
    let proof = |host_before| RunCredit {
        start,
        sealed_before: &stamps,
        host_before,
        allow_old_external: false,
    };
    assert!(matches!(
        walked.credit(proof(None), &mut memo, &NoLease).unwrap(),
        Credit::ShapeOnly { uncredited, .. } if uncredited == [anchor]
    ));
    assert!(matches!(
        walked.credit(proof(Some(&host)), &mut memo, &NoLease).unwrap(),
        Credit::Credited { lane, .. } if !lane.is_strict()
    ));
}

fn temp_log(checkout: &Path) -> QuestionLog {
    let question = Question {
        order: 1,
        pid: 1,
        call: "newfstatat",
        act: Act::Stat,
        base: Base::Root,
        path: "/tmp/..".into(),
        follow: Follow::Follow,
        flags: String::new(),
        outcome: Outcome::Ok,
        kernel: None,
    };
    QuestionLog::from_parts(checkout.into(), checkout.into(), vec![question], vec![], 0)
}

fn sealed_non_temp(walked: &Walked, anchor: &Label) -> BTreeMap<Label, Stamp> {
    walked
        .shape()
        .labels()
        .filter_map(|id| {
            let label = walked.shape().label(id);
            let Seen::Present(present) = walked.seen_at(id)? else {
                return None;
            };
            (&label != anchor).then(|| (label, *present.stamp()))
        })
        .collect()
}
