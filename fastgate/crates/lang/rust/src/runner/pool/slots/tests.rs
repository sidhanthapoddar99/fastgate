use super::*;
use crate::builds::turn::open;
use fastgate_base::fs::claimed::Claimed;
use fastgate_queue::run_table::Place;
use fastgate_schedule::run_table::{Allowance, Busy, Takes};

const GIB: u64 = 1 << 30;
const ANY: Next = Next::Case {
    failed: false,
    takes: Takes::Unknown,
};

/// Targets of one run of `slots` threads with 16 GiB, each at its place and with its cap.
fn members<const N: usize>(slots: u32, caps: [u32; N]) -> (tempfile::TempDir, [Member; N]) {
    let dir = tempfile::tempdir().expect("a folder");
    let run = Claimed::claim(&dir.path().join("run")).expect("the run's folder");
    let allowance = Allowance {
        memory: 16 * GIB,
        most: None,
    };
    let mut place = 0;
    let members = caps.map(|cap| {
        place += 1;
        let table = Place {
            run: &run,
            memory: None,
        };
        let turns = open(table, allowance, slots).expect("the table");
        Member::new(cap, Some((turns, (format!("t{place}"), place))), later())
    });
    (dir, members)
}

fn later() -> Instant {
    clock::now() + Duration::from_secs(60)
}

/// One launch, on a thread of its own as a worker's is, because a thread that holds one may not wait
/// for another.
fn got(asker: &Asker<'_>) -> Option<Launch> {
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| asker.launch(ANY, GIB, None, 1).expect("an answer"));
        worker.join().expect("a worker")
    })
}

fn end(launch: Launch) {
    launch.end(Ended::Gone).expect("given back");
}

/// Two targets never have more launches than the run has threads, and a slot goes to whichever
/// target can use it, long after the target that had it is done.
#[test]
fn every_slot_of_the_run_is_for_whoever_can_use_it() {
    let (_dir, members) = members(3, [8, 8]);
    let [a, b] = members.each_ref().map(Member::asker);
    let first: Vec<_> = (0..3).map(|_| got(&a).expect("free")).collect();
    assert!(got(&b).is_none(), "the run has three threads");
    first.into_iter().for_each(end);
    let all: Vec<_> = (0..3).map(|_| got(&b).expect("free")).collect();
    assert!(got(&b).is_none());
    all.into_iter().for_each(end);
}

/// A target at its cap could not use a slot, so it does not keep one from a later target.
#[test]
fn a_target_at_its_cap_starts_nothing_and_holds_nobody_back() {
    let (_dir, members) = members(3, [1, 8]);
    let [a, b] = members.each_ref().map(Member::asker);
    let own = got(&a).expect("free");
    let others = [got(&b).expect("free"), got(&b).expect("free")];
    assert!(got(&a).is_none(), "its cap is one");
    let [one, other] = others;
    end(one);
    assert!(got(&a).is_none(), "its cap is one");
    let next = got(&b).expect("the free slot is b's");
    [own, other, next].into_iter().for_each(end);
}

/// While a core is idle a target has more cases at once than the run has threads, but never more than
/// its own cap.
#[test]
fn idle_cores_take_a_target_beyond_the_runs_threads_to_its_cap() {
    let (_dir, [target]) = members(2, [3]);
    let (turns, _) = target.run.as_ref().expect("a run's target");
    let asker = target.asker();
    let mut all = vec![got(&asker).expect("free"), got(&asker).expect("free")];
    let idle = Busy {
        run: 100,
        machine: 100,
        usual: 2,
    };
    for _ in 0..2 {
        assert!(got(&asker).is_none());
        turns
            .look(Some(idle), Some(Duration::from_secs(60)))
            .expect("written");
        all.extend(got(&asker));
    }
    assert_eq!(all.len(), 3);
    all.into_iter().for_each(end);
}

/// The first target in line gets the next slot, until it says that it has nothing to start.
#[test]
fn a_target_that_rests_leaves_the_line() {
    let (_dir, members) = members(1, [8, 8]);
    let [a, b] = members.each_ref().map(Member::asker);
    let busy = got(&b).expect("free");
    assert!(got(&a).is_none());
    end(busy);
    assert!(got(&b).is_none(), "a waited first");
    a.rest().expect("written");
    end(got(&b).expect("a waits no more"));
}

/// A wait that ends without a slot leaves no place in line.
#[test]
fn a_wait_ends_when_it_is_stopped_or_the_time_is_up() {
    let (_dir, [mut first, second]) = members(1, [8, 8]);
    let (a, b) = (first.asker(), second.asker());
    let busy = got(&b).expect("free");
    assert!(a.list(GIB, &|| true).expect("an answer").is_none());
    end(busy);
    end(got(&b).expect("nobody waits before it"));
    end(a.list(GIB, &|| false).expect("an answer").expect("free"));
    drop(a);
    first.deadline = clock::now();
    let late = first.asker().list(GIB, &|| false);
    assert!(late.expect("an answer").is_none());
}

/// The part of a target that lists its programs waits for a slot. Its case workers have nothing to
/// start yet, and that takes no place from the listing.
#[test]
fn a_part_that_rests_leaves_the_target_in_line_for_another() {
    let (_dir, [first, second]) = members(1, [8, 8]);
    let (lists, runs, b) = (first.asker(), first.asker(), second.asker());
    let busy = got(&b).expect("free");
    assert!(got(&lists).is_none());
    runs.rest().expect("written");
    end(busy);
    assert!(got(&b).is_none(), "the listing waited first");
    lists.rest().expect("written");
    end(got(&b).expect("nobody waits before it"));
}

/// Threads of one target ask at once and never pass its cap.
#[test]
fn many_threads_of_a_target_never_pass_its_cap() {
    use std::sync::atomic::AtomicUsize;
    let (_dir, [member]) = members(8, [2]);
    let (now, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
    std::thread::scope(|scope| {
        for _ in 0..6 {
            scope.spawn(|| {
                for _ in 0..20 {
                    let launch = loop {
                        if let Some(launch) = got(&member.asker()) {
                            break launch;
                        }
                        std::thread::yield_now();
                    };
                    most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    now.fetch_sub(1, Ordering::SeqCst);
                    end(launch);
                }
            });
        }
    });
    assert!(most.load(Ordering::SeqCst) <= 2);
}

/// A target at its cap gives its next slot to a listing that waits, not to the case that asks first.
#[test]
fn a_listing_goes_before_the_cases_of_its_target() {
    let (_dir, members) = members(3, [1]);
    let [target] = &members;
    let cases = target.asker();
    let running = got(&cases).expect("a free slot");
    std::thread::scope(|scope| {
        let listing = scope.spawn(|| {
            let launch = target.asker().list(GIB, &|| false);
            end(launch.expect("an answer").expect("a slot"));
        });
        while target.listings.load(Ordering::Acquire) == 0 {
            std::thread::yield_now();
        }
        end(running);
        let first = got(&cases);
        assert!(first.is_none() || target.listings.load(Ordering::Acquire) == 0);
        first.into_iter().for_each(end);
        listing.join().expect("the listing got its slot");
    });
    end(got(&cases).expect("the slot is free again"));
}

#[test]
fn a_target_that_runs_alone_counts_its_own_launches() {
    let alone = Member::new(2, None, later());
    let alone = alone.asker();
    let both = [got(&alone).expect("free"), got(&alone).expect("free")];
    assert_eq!(both.each_ref().map(Launch::at_once), [1, 2]);
    assert!(got(&alone).is_none());
    both.into_iter().for_each(end);
    let last = got(&alone).expect("both came back");
    assert_eq!(last.at_once(), 1);
    end(last);
}

/// A slot can go to the next launch while the worker that gave it back is still there. The two never
/// held it at once.
#[test]
fn a_launch_whose_slot_is_back_counts_no_more() {
    let (_dir, [target]) = members(2, [8]);
    let asker = target.asker();
    let both = [got(&asker).expect("free"), got(&asker).expect("free")];
    assert_eq!(both.each_ref().map(Launch::at_once), [1, 2]);
    let [first, other] = both;
    let (grant, still_there) = first.into_parts();
    grant.expect("a slot").end().expect("given back");
    let next = got(&asker).expect("the slot that came back");
    assert_eq!(next.at_once(), 2);
    drop(still_there);
    [other, next].into_iter().for_each(end);
}

/// What could still run keeps its slot, and nothing of the run starts any more.
#[test]
fn a_launch_not_shown_gone_stops_the_run() {
    let (_dir, members) = members(4, [8, 8]);
    let [a, b] = members.each_ref().map(Member::asker);
    let launch = got(&a).expect("free");
    let why = launch
        .end(Ended::Unknown("it may still run".into()))
        .expect_err("it stays held");
    assert!(why.contains("it may still run"), "{why}");
    assert!(b.launch(ANY, GIB, None, 1).is_err());
}

#[test]
fn one_process_not_shown_gone_outweighs_the_others() {
    let mut ended = Ended::NotStarted;
    ended.add(Ended::Gone);
    assert!(matches!(ended, Ended::Gone));
    ended.add(Ended::Unknown("lost".into()));
    ended.add(Ended::Gone);
    assert!(matches!(ended, Ended::Unknown(why) if why == "lost"));
}
