use super::*;

#[test]
fn stopping_a_speculative_writer_leaves_no_pass_or_attempt_mark() {
    let fixture = Fixture::new();
    let weak = Digest::of(b"speculative recipe");
    let mut writer = Writer::speculative(&fixture.store, &fixture.checkout);
    passing(&fixture, &mut writer, &weak, &mut Memo::new());

    drop(writer);

    assert!(fixture.store.segments().unwrap().is_empty());
    assert_eq!(fixture.store.attempts(&weak).unwrap().begun(), 0);
    assert!(!fixture.store.is_quarantined(&weak).unwrap());
}

#[test]
fn stopping_a_failing_speculative_writer_leaves_no_refusal() {
    let fixture = Fixture::new();
    let weak = Digest::of(b"speculative failed recipe");
    let mut writer = Writer::speculative(&fixture.store, &fixture.checkout);
    let mut memo = Memo::new();
    let attempt = fixture.begin(&writer, &weak, &mut memo);
    let evidence = fixture.walk();
    let finished = attempt
        .prepare(
            complete(&evidence, &Facts::new(), Verdict::Failed),
            &mut memo,
            &NoLease,
        )
        .unwrap();
    let Disposition::Refused(key) = writer.push(finished).unwrap() else {
        panic!("expected a prepared refusal")
    };

    drop(writer);

    assert!(!fixture.store.is_refused(&key).unwrap());
    assert_eq!(fixture.store.attempts(&weak).unwrap().begun(), 0);
}

#[test]
fn completing_a_speculative_writer_publishes_the_ordinary_pass() {
    let fixture = Fixture::new();
    let weak = Digest::of(b"credited speculative recipe");
    let mut writer = Writer::speculative(&fixture.store, &fixture.checkout);
    let key = passing(&fixture, &mut writer, &weak, &mut Memo::new());
    assert!(fixture.store.segments().unwrap().is_empty());

    assert!(writer.publish().unwrap().is_some());

    assert!(matches!(
        fixture.store.segments().unwrap().pass(&key).unwrap(),
        Found::Pass(_)
    ));
    assert!(matches!(
        fixture.store.read_seal(&fixture.checkout).unwrap(),
        SealRead::Absent
    ));
    assert!(fixture.store.attempts(&weak).unwrap().is_resolved());
}
