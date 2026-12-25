use super::*;
use fastgate_run::session::resource_order::{Claim, Claims};
use fastgate_workspace::config::JobId;
fn job(name: &str) -> JobId {
    JobId::Target(name.to_owned())
}
/// A claim where each service and each private copy takes one byte.
fn claim(names: &[&str], private: u64) -> Claim {
    sized(names, private, 1)
}

fn sized(names: &[&str], private: u64, each: u64) -> Claim {
    Claim {
        shared: names.iter().map(|s| (s.to_string(), each)).collect(),
        private: private * each,
        ..Default::default()
    }
}

fn fixture() -> Vec<(JobId, Claim)> {
    of_size(1)
}

fn of_size(each: u64) -> Vec<(JobId, Claim)> {
    vec![
        (job("a"), sized(&["x"], 0, each)),
        (job("b"), sized(&["y"], 0, each)),
        (job("c"), sized(&["x"], 0, each)),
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
fn private_claims_are_per_worker_but_x_is_charged_once() {
    let jobs = vec![(job("a"), claim(&["x"], 1)), (job("b"), claim(&["x"], 1))];
    let order = Order::plan(jobs, false).unwrap();
    assert_eq!(order.needed, 2);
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
fn start_on_one_side_of_a_bridge_to_fit_two_slots() {
    let jobs = vec![
        (job("a"), claim(&["x", "y"], 0)),
        (job("b"), claim(&["x"], 1)),
        (job("c"), claim(&["y"], 1)),
    ];
    assert_eq!(Order::plan(jobs.clone(), true).unwrap().needed, 3);
    assert_eq!(Order::plan(jobs, false).unwrap().needed, 2);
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
    assert_eq!(Order::plan(jobs, false).unwrap().needed, 2);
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
fn the_least_memory_of_the_services_comes_from_their_shared_order() {
    let each = 3 << 30;
    let jobs = [["x", "y"], ["x", "z"], ["x", "z"], ["y", "w"], ["y", "w"]]
        .iter()
        .enumerate()
        .map(|(i, set)| (job(&i.to_string()), sized(set, 0, each)))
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
        (job("large"), sized(&["l"], 0, 2048 * MIB)),
        (job("other"), sized(&[], 1, 2048 * MIB)),
        (job("small"), sized(&["s"], 0, 512 * MIB)),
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
        (job("a"), claim(&["x"], 0)),
        (job("b"), behind(claim(&["y"], 0), "a")),
        (job("c"), behind(claim(&["x"], 0), "b")),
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
