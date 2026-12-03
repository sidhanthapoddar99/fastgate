use super::*;
use fastgate_passes::PROJECT_CAP_BYTES;

#[test]
fn skipped_failure_shape_blocks_reuse_of_an_earlier_shape() {
    let mut fixture = Fixture::new();
    let weak = Digest::of(b"checked");
    let other = fixture.checkout.path().join("additional-input");
    std::fs::write(&other, b"still present after failure").unwrap();
    settled(&fixture.checkout, "");
    settled(&fixture.checkout, "additional-input");

    let mut memo = Memo::new();
    let mut writer = fixture.writer();
    let old_key = passing(&fixture, &mut writer, &weak, &mut memo);
    writer.publish().unwrap();
    assert!(matches!(
        fixture.store.segments().unwrap().pass(&old_key).unwrap(),
        Found::Pass(_)
    ));

    fixture.store = fixture.store.with_results_bytes(PROJECT_CAP_BYTES);
    record_failed_shape(&fixture, &weak, &other, &mut memo);
    assert!(fixture.store.attempts(&weak).unwrap().is_resolved());
    assert_eq!(
        fixture.store.segments().unwrap().pass(&old_key).unwrap(),
        Found::Miss(Miss::Quarantined)
    );
}

fn record_failed_shape(fixture: &Fixture, weak: &Digest, other: &Path, memo: &mut Memo) {
    let mut writer = fixture.writer();
    let enrolment = Enrolment {
        tracked: &["additional-input".into()],
        ..Enrolment::default()
    };
    let attempt = writer
        .begin(weak, &fixture.roots, enrolment, memo, &NoLease)
        .unwrap();
    let walked = read_walk(&fixture.roots, other.to_owned());
    let finished = attempt
        .prepare(
            complete(&walked, &Facts::new(), Verdict::Failed),
            memo,
            &NoLease,
        )
        .unwrap();
    assert!(matches!(
        writer.push(finished).unwrap(),
        Disposition::Refused(_)
    ));
    assert!(writer.publish().unwrap().is_none());
}
