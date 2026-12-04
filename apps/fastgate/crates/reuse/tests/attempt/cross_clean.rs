use super::*;

#[test]
fn a_cross_clean_hedge_counts_only_when_the_matching_pass_is_published() {
    let fixture = Fixture::new();
    let weak = Digest::of(b"cross-clean recipe");
    let mut memo = Memo::new();
    let mut writer = fixture.writer();
    let key = passing(&fixture, &mut writer, &weak, &mut memo);
    writer.publish().unwrap();

    let facts = Facts::new();
    let coverage = coverage();
    for (expected, cancelled) in [(Digest::of(b"other key"), false), (key, true), (key, false)] {
        let mut writer = fixture.writer();
        let attempt = fixture.begin(&writer, &weak, &mut memo);
        let walked = fixture.walk();
        let outcome = if cancelled {
            Outcome::Cancelled
        } else {
            complete(&walked, &facts, passed(&coverage))
        };
        let mut finished = attempt.prepare(outcome, &mut memo, &NoLease).unwrap();
        finished.mark_cross_clean(expected);
        writer.push(finished).unwrap();
        assert_eq!(fixture.store.cross_clean_count(&weak).unwrap(), 0);
        writer.publish().unwrap();
    }

    assert_eq!(fixture.store.cross_clean_count(&weak).unwrap(), 1);
}

#[test]
fn a_speculative_pass_cannot_credit_a_cross_clean_hedge() {
    let fixture = Fixture::new();
    let weak = Digest::of(b"speculative recipe");
    let mut memo = Memo::new();
    let mut writer = fixture.writer();
    let key = passing(&fixture, &mut writer, &weak, &mut memo);
    writer.publish().unwrap();

    let mut writer = Writer::speculative(&fixture.store, &fixture.checkout);
    let attempt = fixture.begin(&writer, &weak, &mut memo);
    let walked = fixture.walk();
    let mut finished = attempt
        .prepare(
            complete(&walked, &Facts::new(), passed(&coverage())),
            &mut memo,
            &NoLease,
        )
        .unwrap();
    finished.mark_cross_clean(key);
    assert_eq!(writer.push(finished).unwrap(), Disposition::Pass(key));
    assert!(writer.publish().unwrap().is_some());
    assert_eq!(fixture.store.cross_clean_count(&weak).unwrap(), 0);
}
