use super::*;
use fastgate_run::session::resource_order::{Claim, Claims};
use fastgate_workspace::config::JobId;
fn job(name: &str) -> JobId {
    JobId::Target(name.to_owned())
}
fn claim(names: &[&str], private: usize) -> Claim {
    Claim {
        shared: names.iter().map(|s| s.to_string()).collect(),
        private,
        ..Default::default()
    }
}

fn fixture() -> Vec<(JobId, Claim)> {
    vec![
        (job("a"), claim(&["x"], 0)),
        (job("b"), claim(&["y"], 0)),
        (job("c"), claim(&["x"], 0)),
    ]
}

#[test]
fn one_slot_finishes_x_consumers_before_admitting_y() {
    let order = Order::plan(fixture(), false).unwrap();
    assert_eq!(order.slots, 1);
    assert_eq!(order.jobs, [job("a"), job("c"), job("b")]);
}

#[test]
fn fixed_prerequisite_order_holds_x_through_y() {
    let order = Order::plan(fixture(), true).unwrap();
    assert_eq!(order.slots, 2);
    let why = order.check(1).unwrap_err();
    assert!(
        why.contains("a") && why.contains("b") && why.contains("2"),
        "{why}"
    );
}

#[test]
fn private_claims_are_per_worker_but_x_is_charged_once() {
    let jobs = vec![(job("a"), claim(&["x"], 1)), (job("b"), claim(&["x"], 1))];
    let order = Order::plan(jobs, false).unwrap();
    assert_eq!(order.slots, 2);
    assert_eq!(order.parallel, 3);
}

#[test]
fn a_shared_claim_waits_for_its_last_pending_client() {
    let mut run = Claims::new(fixture(), 1, false).unwrap();
    assert_eq!(run.ready(), [job("a"), job("c")]);
    run.begin(&job("a")).unwrap();
    assert!(run.begin(&job("b")).is_err());
    assert!(run.remove(&job("a")).is_empty());
    assert_eq!(run.ready(), [job("c")]);
    assert_eq!(run.remove(&job("c")), ["x"]);
    assert_eq!(run.ready(), [job("b")]);
}

#[test]
fn cancellation_while_starting_keeps_the_pending_peer() {
    let mut run = Claims::new(fixture(), 1, false).unwrap();
    run.begin(&job("a")).unwrap();
    assert!(run.remove(&job("a")).is_empty());
    run.begin(&job("c")).unwrap();
    assert!(run.remove(&job("a")).is_empty());
    assert_eq!(run.remove(&job("c")), ["x"]);
    assert_eq!(run.ready(), [job("b")]);
}

#[test]
fn a_short_grant_always_leaves_memory_for_the_runner() {
    let each = 1 << 30;
    let budget = Budget {
        bytes: 2 * each,
        order: Some((Order::plan(fixture(), false).unwrap(), each)),
        ..Default::default()
    };
    assert_eq!(
        budget
            .fit(2 * each + fastgate_queue::MIN_COLD_MEMORY - 1)
            .unwrap(),
        each
    );
}

#[test]
fn start_on_one_side_of_a_bridge_to_fit_two_slots() {
    let jobs = vec![
        (job("a"), claim(&["x", "y"], 0)),
        (job("b"), claim(&["x"], 1)),
        (job("c"), claim(&["y"], 1)),
    ];
    assert_eq!(Order::plan(jobs.clone(), true).unwrap().slots, 3);
    assert_eq!(Order::plan(jobs, false).unwrap().slots, 2);
}

#[test]
fn fund_a_useful_runner_before_another_service() {
    let each = 1 << 30;
    let budget = Budget {
        bytes: 2 * each,
        order: Some((Order::plan(fixture(), false).unwrap(), each)),
        ..Default::default()
    };
    for grant in [2 * each + 4096, 2 * each + 4097] {
        assert_eq!(budget.fit(grant).unwrap(), each);
    }
    assert_eq!(budget.runner(2 * each).unwrap(), each);
    assert_eq!(budget.fit_after(6 * each, 5 * each).unwrap(), each);
    assert!(budget.fit_after(6 * each - 1, 5 * each).is_err());
    assert_eq!(budget.fit_after(7 * each, 5 * each).unwrap(), 2 * each);
}

#[test]
fn a_chain_with_equal_width_consumers_can_begin_at_an_end() {
    let jobs = vec![
        (job("a"), claim(&["x", "y"], 0)),
        (job("b"), claim(&["x", "w"], 0)),
        (job("c"), claim(&["y", "z"], 0)),
    ];
    assert_eq!(Order::plan(jobs, false).unwrap().slots, 2);
}

#[test]
fn start_at_a_feasible_end_even_when_both_greedy_orders_pin_three() {
    let jobs = vec![
        (job("a"), claim(&["x"], 1)),
        (job("b"), claim(&["x", "y"], 0)),
        (job("c"), claim(&["x", "z"], 0)),
        (job("d"), claim(&["y"], 1)),
        (job("e"), claim(&["z"], 1)),
    ];
    let mut run = Claims::new(jobs, 2, false).unwrap();
    for _ in 0..5 {
        let id = run.ready().into_iter().next().unwrap();
        run.begin(&id).unwrap();
        run.remove(&id);
    }
}

#[test]
fn backtrack_after_a_required_first_consumer() {
    let mut jobs = vec![
        (job("t"), claim(&["h"], 2)),
        (job("a"), claim(&["h", "x"], 1)),
        (job("b"), claim(&["h", "x", "y"], 0)),
        (job("c"), claim(&["h", "x", "z"], 0)),
        (job("d"), claim(&["h", "y"], 1)),
        (job("e"), claim(&["h", "z"], 1)),
    ];
    assert!(Claims::new(jobs.clone(), 3, true).is_err());
    for i in 1..=16 {
        let name = format!("w{i:02}");
        jobs.push((job(&name), claim(&[&name], 0)));
    }
    let mut run = Claims::new(jobs, 3, false).unwrap();
    for _ in 0..22 {
        let id = run.ready().into_iter().next().unwrap();
        run.begin(&id).unwrap();
        run.remove(&id);
    }
}

// A server kept between runs needs `release`, which only Linux takes.
#[cfg(all(test, target_os = "linux"))]
mod warm;

#[test]
fn case_and_batch_claims_count_places_instead_of_targets() {
    let mut claims = vec![];
    for (name, n) in [("command", 1), ("cases", 2), ("files", 2)] {
        let mut c = claim(&[], 0);
        c.limited.insert("x".into(), (n, 3));
        claims.push((job(name), c));
    }
    let mut order = Claims::new(claims, 1, true).unwrap();
    assert_eq!(order.ready(), [job("command"), job("cases")]);
    order.begin(&job("command")).unwrap();
    order.begin(&job("cases")).unwrap();
    order.remove(&job("command"));
    assert!(order.ready().is_empty());
}

#[test]
fn a_pool_floor_uses_the_feasible_shared_order() {
    let jobs = [["x", "y"], ["x", "z"], ["x", "z"], ["y", "w"], ["y", "w"]]
        .iter()
        .enumerate()
        .map(|(i, set)| (job(&i.to_string()), claim(set, 0)))
        .collect();
    let order = Order::plan(jobs, false).unwrap();
    order.check(2).unwrap();
    let each = 3 << 30;
    let budget = Budget {
        bytes: each * 4,
        order: Some((order, each)),
        ..Default::default()
    };
    assert_eq!(budget.minimum(), 2 * each);
}
