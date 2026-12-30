use super::*;
use fastgate_run::session::resource_order::{Claim, Claims};
use fastgate_workspace::config::JobId;
fn job(name: &str) -> JobId {
    JobId::Target(name.to_owned())
}

fn claim(names: &[&str]) -> Claim {
    sized(names, 1)
}

fn sized(names: &[&str], each: u64) -> Claim {
    Claim {
        shared: names.iter().map(|s| (s.to_string(), each)).collect(),
        ..Default::default()
    }
}

fn fixture() -> Vec<(JobId, Claim)> {
    of_size(1)
}

fn of_size(each: u64) -> Vec<(JobId, Claim)> {
    vec![
        (job("a"), sized(&["x"], each)),
        (job("b"), sized(&["y"], each)),
        (job("c"), sized(&["x"], each)),
    ]
}

#[test]
fn one_slot_finishes_x_consumers_before_admitting_y() {
    let order = Order::plan(fixture(), false).unwrap();
    assert_eq!(order.needed, 1);
    assert_eq!(order.jobs, [job("a"), job("c"), job("b")]);
}

#[test]
fn fixed_prerequisite_order_holds_x_through_y() {
    let order = Order::plan(of_size(1 << 30), true).unwrap();
    assert_eq!(order.needed, 2 << 30);
    let why = order.check(1 << 30).unwrap_err();
    assert!(
        why.contains("order for a, b needs 2.0 GiB") && why.contains("has 1.0 GiB"),
        "{why}"
    );
}

#[test]
fn two_consumers_pay_for_x_only_once() {
    let jobs = vec![
        (job("a"), claim(&["x", "a"])),
        (job("b"), claim(&["x", "b"])),
    ];
    let order = Order::plan(jobs, false).unwrap();
    assert_eq!(order.needed, 2);
    assert_eq!(order.parallel, 3);
}

#[test]
fn container_reservation_funds_each_independent_consumer_and_respects_the_grant() {
    let jobs = vec![
        (job("a"), sized(&["x"], 2 << 30)),
        (job("b"), sized(&["y"], 1 << 30)),
    ];
    let order = Order::plan(jobs, false).unwrap();
    let budget = Budget {
        bytes: order.parallel,
        order: Some((order, 1 << 30)),
        ..Default::default()
    };
    assert_eq!(budget.bytes, 3 << 30);
    assert!(budget.runner(2 << 30).is_err());
    assert_eq!(budget.runner(5 << 30).unwrap(), 2 << 30);
    assert!(Order::plan(of_size(u64::MAX), false).is_err());
    assert_eq!(Order::plan(vec![], false).unwrap().parallel, 0);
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
        order: Some((Order::plan(of_size(each), false).unwrap(), each)),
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
fn next_prefers_the_client_that_opens_no_new_service() {
    let jobs = vec![
        (job("a"), claim(&["x", "y"])),
        (job("b"), claim(&["x", "b"])),
        (job("c"), claim(&["y"])),
    ];
    assert_eq!(Order::plan(jobs.clone(), true).unwrap().needed, 3);
    let order = Order::plan(jobs, false).unwrap();
    assert_eq!(order.needed, 2);
    assert_eq!(order.jobs, [job("a"), job("c"), job("b")]);
}

#[test]
fn fund_a_useful_runner_before_another_service() {
    let each = 1 << 30;
    let budget = Budget {
        bytes: 2 * each,
        order: Some((Order::plan(of_size(each), false).unwrap(), each)),
        ..Default::default()
    };
    for grant in [2 * each + 4096, 2 * each + 4097] {
        assert_eq!(budget.fit(grant).unwrap(), each);
    }
    assert_eq!(budget.runner(2 * each).unwrap(), each);
}

#[test]
fn a_chain_with_equal_width_consumers_can_begin_at_an_end() {
    let jobs = vec![
        (job("a"), claim(&["x", "y"])),
        (job("b"), claim(&["x", "w"])),
        (job("c"), claim(&["y", "z"])),
    ];
    assert_eq!(Order::plan(jobs, false).unwrap().needed, 2);
}

#[test]
fn start_at_a_feasible_end_even_when_both_greedy_orders_pin_three() {
    let jobs = vec![
        (job("a"), claim(&["x", "a"])),
        (job("b"), claim(&["x", "y"])),
        (job("c"), claim(&["x", "z"])),
        (job("d"), claim(&["y", "d"])),
        (job("e"), claim(&["z", "e"])),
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
        (job("t"), claim(&["h", "t1", "t2"])),
        (job("a"), claim(&["h", "x", "a"])),
        (job("b"), claim(&["h", "x", "y"])),
        (job("c"), claim(&["h", "x", "z"])),
        (job("d"), claim(&["h", "y", "d"])),
        (job("e"), claim(&["h", "z", "e"])),
    ];
    assert!(Claims::new(jobs.clone(), 3, true).is_err());
    for i in 1..=16 {
        let name = format!("w{i:02}");
        jobs.push((job(&name), claim(&[&name])));
    }
    let mut run = Claims::new(jobs, 3, false).unwrap();
    for _ in 0..22 {
        let id = run.ready().into_iter().next().unwrap();
        run.begin(&id).unwrap();
        run.remove(&id);
    }
}

mod bound;
mod files;
mod room;
mod start;
mod threads;
// Only Linux keeps a service between runs.
#[cfg(all(test, target_os = "linux"))]
mod warm;

#[test]
fn case_and_batch_claims_count_places_instead_of_targets() {
    let mut claims = vec![];
    for (name, n) in [("command", 1), ("cases", 2), ("files", 2)] {
        let mut c = Claim::default();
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
fn the_least_memory_of_the_services_comes_from_their_shared_order() {
    let each = 3 << 30;
    let jobs = [["x", "y"], ["x", "z"], ["x", "z"], ["y", "w"], ["y", "w"]]
        .iter()
        .enumerate()
        .map(|(i, set)| (job(&i.to_string()), sized(set, each)))
        .collect();
    let order = Order::plan(jobs, false).unwrap();
    order.check(2 * each).unwrap();
    let budget = Budget {
        bytes: each * 4,
        order: Some((order, each)),
        ..Default::default()
    };
    assert_eq!(budget.minimum(), 2 * each);
}

/// A large and a small service fit where two large ones do not: a count of two would admit both.
#[test]
fn services_of_different_sizes_run_together_only_where_their_bytes_fit() {
    const MIB: u64 = 1 << 20;
    let jobs = vec![
        (job("large"), sized(&["l"], 2048 * MIB)),
        (job("other"), sized(&["o"], 2048 * MIB)),
        (job("small"), sized(&["s"], 512 * MIB)),
    ];
    let order = Order::plan(jobs.clone(), false).unwrap();
    assert_eq!(order.parallel, 4608 * MIB);
    assert_eq!(order.needed, 2048 * MIB, "one after the other");
    let mut run = Claims::new(jobs.clone(), 2560 * MIB, false).unwrap();
    let first = run.ready();
    let held: u64 = first
        .iter()
        .map(|id| if *id == job("small") { 512 } else { 2048 })
        .sum();
    assert!(held <= 2560, "{first:?}");
    for id in &first {
        run.begin(id).unwrap();
    }
    for id in [job("large"), job("other"), job("small")] {
        run.remove(&id);
    }
    assert!(Claims::new(jobs, 2047 * MIB, false).is_err());
}

/// The order that the memory of the services goes by keeps to `after`, although another order needs
/// less, because a job that may not start would keep the room of the one that it waits for.
#[test]
fn the_order_of_the_services_keeps_the_order_of_the_checks() {
    let behind = |mut claim: Claim, first: &str| {
        claim.after.insert(job(first));
        claim
    };
    let jobs = vec![
        (job("a"), claim(&["x"])),
        (job("b"), behind(claim(&["y"]), "a")),
        (job("c"), behind(claim(&["x"]), "b")),
    ];
    let order = Order::plan(jobs.clone(), false).unwrap();
    assert_eq!(
        (order.jobs, order.needed),
        (vec![job("a"), job("b"), job("c")], 2)
    );
    assert!(Claims::new(jobs.clone(), 1, false).is_err());
    let mut run = Claims::new(jobs, 2, false).unwrap();
    for name in ["a", "b", "c"] {
        run.begin(&job(name)).unwrap();
        run.remove(&job(name));
    }
}
