use super::*;

#[test]
fn a_build_can_fund_its_files_beside_another_run_without_widening() {
    let case = "lease::growth::tests::loan::builds::a_build_can_fund_its_files_beside_another_run_without_widening";
    let Some(root) = private_queue(case) else {
        return;
    };
    let run = Runs::new(root);
    let events = run.events();
    let before = run.stands();
    // All four GiB of this run are needed for the disk build and its margin.
    let extra = events.fund_build(&run.lease, 1..=2 * GIB);
    let after = run.stands();
    let width = run.lease.threads();
    run.end();
    assert_eq!(before, (4, 4, 4));
    assert_eq!(extra, 2 * GIB);
    assert_eq!(after, (6, 6, 6));
    assert_eq!(width, 1);
}

#[test]
fn a_build_cannot_spend_a_peers_promise_on_a_short_machine() {
    let case = "lease::growth::tests::loan::builds::a_build_cannot_spend_a_peers_promise_on_a_short_machine";
    let Some(root) = private_queue(case) else {
        return;
    };
    let run = Runs::new(root);
    let mut events = run.events();
    // Enough for the ordinary live floor, but the 8 GiB reserve must
    // remain free for builds that can outlive their grant.
    events.queue.probe = Probe::Fixed(Machine::fixed(2, 128 * GIB, 11 * GIB));
    let extra = events.fund_build(&run.lease, 1..=2 * GIB);
    let after = run.stands();
    run.end();
    assert_eq!(extra, 0);
    assert_eq!(after, (4, 4, 4));
}

#[test]
fn a_build_does_not_keep_an_increase_too_small_for_its_margin() {
    let case = "lease::growth::tests::loan::builds::a_build_does_not_keep_an_increase_too_small_for_its_margin";
    let Some(root) = private_queue(case) else {
        return;
    };
    let run = Runs::new(root);
    // The live ceiling is 16 GiB including the 4 GiB already committed.
    let extra = run.events().fund_build(&run.lease, 13 * GIB..=15 * GIB);
    let after = run.stands();
    run.end();
    assert_eq!(extra, 0);
    assert_eq!(after, (4, 4, 4));
}
