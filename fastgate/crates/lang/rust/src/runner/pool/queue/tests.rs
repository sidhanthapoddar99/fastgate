use super::*;

impl Named for &CaseId {
    fn id(&self) -> &CaseId {
        self
    }

    fn binary(&self) -> &str {
        self.0.split_once(' ').map_or(self.0.as_str(), |(b, _)| b)
    }

    fn folder(&self) -> &Path {
        Path::new(self.binary())
    }
}

impl<T: Named> Queue<'_, T> {
    fn claim(&self) -> Option<T> {
        self.choose().claim()
    }
}

fn passed(takes: Takes) -> Option<Next> {
    let failed = false;
    Some(Next::Case { failed, takes })
}

fn drained<'a>(queue: &Queue<'_, &'a CaseId>) -> Vec<&'a CaseId> {
    std::iter::from_fn(|| queue.claim()).collect()
}

fn bin_cases(binary: &str, count: usize) -> Vec<CaseId> {
    (0..count)
        .map(|i| CaseId(format!("{binary} c{i:03}")))
        .collect()
}

#[test]
fn a_recent_failure_goes_first_then_untimed_cases_then_timed_ones() {
    let [a, b, c, d] = ["a", "b", "c", "d"].map(|name| CaseId(name.into()));
    let priors = [
        CasePriority {
            case: b.clone(),
            last_failed: true,
            p95: Some(Duration::from_secs(1)),
        },
        CasePriority {
            case: d.clone(),
            last_failed: false,
            p95: Some(Duration::from_secs(8)),
        },
    ];
    let queue = Queue::open(&priors, 1);
    queue.add([&a, &b, &c, &d]);
    assert_eq!(drained(&queue), [&b, &a, &c, &d]);
}

#[test]
fn a_case_added_later_still_starts_by_its_rank() {
    let [short, long, later] = ["short", "long", "later"].map(|name| CaseId(name.into()));
    let priors = [CasePriority {
        case: later.clone(),
        last_failed: true,
        p95: Some(Duration::from_secs(9)),
    }];
    let queue = Queue::open(&priors, 1);
    queue.add([&short, &long]);
    assert_eq!(queue.claim(), Some(&short));
    queue.add([&later]);
    assert_eq!(drained(&queue), [&later, &long]);
}

#[test]
fn an_open_queue_may_get_cases_and_a_closed_or_stopped_one_ends() {
    let a = CaseId("a".into());
    let queue = Queue::open(&[], 1);
    assert_eq!(queue.claim(), None);
    assert!(!queue.finished());
    queue.add([&a]);
    queue.close();
    assert!(!queue.finished());
    assert_eq!(queue.claim(), Some(&a));
    assert!(queue.finished());
    let stopped = Queue::open(&[], 1);
    stopped.add([&a]);
    assert!(stopped.has_waiting());
    assert!(stopped.stop());
    assert!(!stopped.stop(), "only the first stop counts");
    assert!(stopped.finished() && !stopped.has_waiting());
    assert_eq!(stopped.claim(), None);
}

#[test]
fn first_rounds_interleave_one_case_per_binary_for_pool_slots() {
    let a = bin_cases("bin_a", 100);
    let b = bin_cases("bin_b", 5);
    let c = bin_cases("bin_c", 1);
    let queue = Queue::open(&[], 4);
    queue.add(a.iter().chain(b.iter()).chain(c.iter()));
    let got = drained(&queue);
    // Round 0: one case from each binary in order.
    assert_eq!(&got[0..3], &[&a[0], &b[0], &c[0]]);
    // Rounds 1..3: remaining binaries take turns up to 4 rounds total.
    assert_eq!(&got[3..9], &[&a[1], &b[1], &a[2], &b[2], &a[3], &b[3]]);
    // After the 4 first rounds, remaining cases drain in original inventory order.
    let mut rest: Vec<&CaseId> = a[4..].iter().collect();
    rest.push(&b[4]);
    assert_eq!(&got[9..], rest.as_slice());
}

#[test]
fn recent_failure_starts_before_every_first_round_case() {
    let a = bin_cases("bin_a", 10);
    let b = bin_cases("bin_b", 5);
    let c = bin_cases("bin_c", 2);
    let priors = [CasePriority {
        case: a[7].clone(),
        last_failed: true,
        p95: None,
    }];
    let queue = Queue::open(&priors, 4);
    queue.add(a.iter().chain(b.iter()));
    assert_eq!(queue.claim(), Some(&a[7]));
    // Even a late-linked binary's round-0 case stays behind a waiting recent failure.
    let priors2 = [CasePriority {
        case: b[4].clone(),
        last_failed: true,
        p95: None,
    }];
    let queue2 = Queue::open(&priors2, 4);
    queue2.add(a.iter().chain(b.iter()));
    queue2.add(c.iter());
    assert_eq!(queue2.claim(), Some(&b[4]));
    assert_eq!(queue2.claim(), Some(&a[0]));
    assert_eq!(queue2.claim(), Some(&b[0]));
    assert_eq!(queue2.claim(), Some(&c[0]));
}

#[test]
fn recent_failures_then_longer_cases_then_edits() {
    let far = bin_cases("far", 2);
    let near = bin_cases("near", 2);
    let failed = bin_cases("failed", 1);
    let timed = |case: &CaseId, last_failed, seconds| CasePriority {
        case: case.clone(),
        last_failed,
        p95: Some(Duration::from_secs(seconds)),
    };
    let priors = [
        timed(&far[0], false, 1),
        timed(&far[1], false, 30),
        timed(&near[0], false, 1),
        timed(&near[1], false, 1),
        timed(&failed[0], true, 1),
    ];
    let edited = BTreeSet::from([PathBuf::from("near")]);
    let queue = Queue::open(&priors, 1).edited(&edited);
    queue.add(far.iter().chain(&near).chain(&failed));
    let got = drained(&queue);
    assert_eq!(got, [&failed[0], &far[1], &near[0], &near[1], &far[0]]);
}

/// The run orders its targets by the case that each would start next.
#[test]
fn the_queue_names_the_case_it_gives_next() {
    let cases = bin_cases("a", 2);
    let priors = [CasePriority {
        case: cases[1].clone(),
        last_failed: false,
        p95: Some(Duration::from_secs(30)),
    }];
    let queue = Queue::open(&priors, 1);
    queue.add(cases.iter());
    let first = queue.choose();
    assert_eq!(first.next(), passed(Takes::Unknown));
    assert_eq!(first.claim(), Some(&cases[0]), "no run has timed it");
    let second = queue.choose();
    assert_eq!(second.next(), passed(Takes::Millis(30_000)));
    assert_eq!(second.claim(), Some(&cases[1]));
    assert_eq!(queue.choose().next(), None);
}

/// A second caller asks the run with the case behind the first one, not with the same one again.
#[test]
fn two_callers_never_ask_with_the_same_case() {
    let cases = bin_cases("a", 2);
    let timed = |case: &CaseId, seconds| CasePriority {
        case: case.clone(),
        last_failed: false,
        p95: Some(Duration::from_secs(seconds)),
    };
    let priors = [timed(&cases[0], 100), timed(&cases[1], 1)];
    let queue = Queue::open(&priors, 1);
    queue.add(cases.iter());
    std::thread::scope(|scope| {
        let first = queue.choose();
        assert_eq!(first.next(), passed(Takes::Millis(100_000)));
        let second = scope.spawn(|| queue.choose().next());
        std::thread::sleep(Duration::from_millis(20));
        assert!(!second.is_finished(), "the first has not claimed its case");
        assert_eq!(first.claim(), Some(&cases[0]));
        let next = second.join().expect("the second caller");
        assert_eq!(next, passed(Takes::Millis(1_000)));
    });
}

#[test]
fn with_no_edited_package_the_order_is_the_recorded_one() {
    let far = bin_cases("far", 2);
    let near = bin_cases("near", 2);
    let priors = [CasePriority {
        case: far[1].clone(),
        last_failed: true,
        p95: Some(Duration::from_secs(30)),
    }];
    let none = BTreeSet::new();
    let plain = Queue::open(&priors, 1);
    let empty = Queue::open(&priors, 1).edited(&none);
    for queue in [&plain, &empty] {
        queue.add(far.iter().chain(&near));
    }
    assert_eq!(drained(&plain), drained(&empty));
    let queue = Queue::open(&priors, 1).edited(&none);
    queue.add(far.iter().chain(&near));
    assert_eq!(drained(&queue)[0], &far[1]);
}

#[test]
fn late_linked_binary_starts_its_first_case_before_remaining_first_binary_cases() {
    let a = bin_cases("bin_a", 20);
    let b = bin_cases("bin_b", 5);
    let queue = Queue::open(&[], 4);
    queue.add(a.iter());
    // Claim past all 4 first rounds of binary A into its tail (`a[4], a[5]`).
    for expected in &a[0..6] {
        assert_eq!(queue.claim(), Some(expected));
    }
    // Binary B links late: its 4 first-round cases jump ahead of `a[6..20]`.
    queue.add(b.iter());
    let rest = drained(&queue);
    assert_eq!(&rest[0..4], &[&b[0], &b[1], &b[2], &b[3]]);
    assert_eq!(rest[4], &a[6]);
    assert_eq!(rest.last().copied(), Some(&b[4]));
}

#[test]
fn same_history_and_inventory_produce_identical_total_order() {
    let a = bin_cases("bin_a", 12);
    let b = bin_cases("bin_b", 6);
    let c = bin_cases("bin_c", 3);
    let priors = [
        CasePriority {
            case: b[3].clone(),
            last_failed: true,
            p95: Some(Duration::from_millis(50)),
        },
        CasePriority {
            case: a[9].clone(),
            last_failed: false,
            p95: Some(Duration::from_secs(5)),
        },
    ];
    let run_once = || {
        let q = Queue::open(&priors, 4);
        q.add(a.iter().chain(b.iter().chain(c.iter())));
        drained(&q)
    };
    assert_eq!(run_once(), run_once());
}

/// The doctests may run beside a case as long as it waits or runs.
#[test]
fn a_case_is_left_until_it_ended() {
    let cases = bin_cases("a", 2);
    let known = Duration::from_secs(3);
    let history = [CasePriority {
        case: cases[0].clone(),
        last_failed: false,
        p95: Some(known),
    }];
    let queue = Queue::open(&history, 1);
    assert!(!queue.has_cases());
    queue.add(&cases);
    let first = queue.claim().expect("the case that no run has timed");
    assert_eq!(first, &cases[1]);
    assert_eq!(queue.times_left(), [Some(known), None]);
    let second = queue.claim().expect("the other case");
    assert!(!queue.has_waiting() && queue.has_cases());
    queue.ended(first);
    assert_eq!(queue.times_left(), [Some(known)]);
    queue.ended(second);
    assert!(!queue.has_cases());
}
