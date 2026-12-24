use super::*;
use std::sync::atomic::AtomicU64;

fn at(start: Instant, ms: u64) -> Instant {
    start + Duration::from_millis(ms)
}

#[test]
fn waiting_is_the_time_no_cpu_was_charged() {
    let t0 = Instant::now();
    let mut tally = Tally::new(t0, Reading::Absent);
    // Before the first child the cgroup is absent: no CPU, so waiting.
    tally.add(at(t0, 100), Reading::Absent);
    // A busy core for the whole 100 ms.
    tally.add(at(t0, 200), Reading::Usec(100_000));
    // Four cores for 25 ms each: as much CPU as the interval, so no waiting is counted.
    tally.add(at(t0, 300), Reading::Usec(200_000));
    // 30 ms of CPU in 100 ms: at least 70 ms with nothing running.
    tally.add(at(t0, 400), Reading::Usec(230_000));
    // Collected: its CPU is final, and the rest is waiting.
    tally.add(at(t0, 500), Reading::Absent);
    let busy = tally.busy().expect("measured");
    assert_eq!(busy.cpu, Duration::from_millis(230));
    assert_eq!(busy.waiting, Duration::from_millis(100 + 70 + 100));
}

#[test]
fn a_target_never_measured_or_once_unread_is_unknown_never_zero() {
    let t0 = Instant::now();
    let mut never = Tally::new(t0, Reading::Absent);
    never.add(at(t0, 100), Reading::Absent);
    never.add(at(t0, 200), Reading::Absent);
    assert_eq!(never.busy(), None, "no cgroup was ever read");
    let mut missed = Tally::new(t0, Reading::Absent);
    missed.add(at(t0, 100), Reading::Usec(50_000));
    missed.add(at(t0, 200), Reading::Unknown);
    missed.add(at(t0, 300), Reading::Usec(90_000));
    assert_eq!(missed.busy(), None, "one failed read hides CPU time");
    assert_eq!(both(Some(Busy::default()), None), None);
}

#[test]
fn a_second_pass_on_the_same_slice_counts_only_its_own_cpu() {
    // One slice, as a target's first pass and its neighbourhood pass share it: the counter
    // keeps the first pass's 4 s when the second starts.
    let counter = AtomicU64::new(0);
    let read = || Sample::from(Reading::Usec(counter.load(Ordering::SeqCst)));
    let ((), first) = watched(&read, &|| None, &|_| {}, || {
        counter.store(4_000_000, Ordering::SeqCst)
    });
    let ((), second) = watched(&read, &|| None, &|_| {}, || {
        counter.store(4_500_000, Ordering::SeqCst)
    });
    let (first, second) = (
        first.busy.expect("measured"),
        second.busy.expect("measured"),
    );
    assert_eq!(first.cpu, Duration::from_millis(4_000));
    assert_eq!(second.cpu, Duration::from_millis(500), "not 4.5 s again");
    assert_eq!(
        both(Some(first), Some(second)).map(|b| b.cpu),
        Some(Duration::from_millis(4_500))
    );
    // The same on a fake clock, with its waiting: 500 ms of CPU in a second.
    let t0 = Instant::now();
    let mut tally = Tally::new(t0, Reading::Usec(4_000_000));
    tally.add(at(t0, 1_000), Reading::Usec(4_500_000));
    let busy = tally.busy().expect("measured");
    assert_eq!(busy.cpu, Duration::from_millis(500));
    assert_eq!(busy.waiting, Duration::from_millis(500));
}

#[test]
fn a_counter_that_goes_back_is_unknown_and_a_new_cgroup_counts_from_zero() {
    let t0 = Instant::now();
    let mut back = Tally::new(t0, Reading::Usec(300_000));
    back.add(at(t0, 100), Reading::Usec(20_000));
    back.add(at(t0, 200), Reading::Usec(90_000));
    assert_eq!(
        back.busy(),
        None,
        "the old cgroup's last CPU was never read"
    );
    let mut remade = Tally::new(t0, Reading::Absent);
    remade.add(at(t0, 100), Reading::Usec(80_000));
    remade.add(at(t0, 200), Reading::Absent);
    remade.add(at(t0, 300), Reading::Usec(30_000));
    let busy = remade.busy().expect("measured");
    assert_eq!(busy.cpu, Duration::from_millis(110));
    assert_eq!(busy.waiting, Duration::from_millis(20 + 100 + 70));
}

#[test]
fn a_panic_in_the_work_stops_the_sampler_and_reaches_the_caller() {
    let read = || Sample::from(Reading::Absent);
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        watched(&read, &|| None, &|_| {}, || panic!("the work failed"))
    }));
    assert!(caught.is_err(), "the panic comes back instead of a hang");
}

#[test]
fn the_watch_reads_while_the_work_runs_and_once_after() {
    let reads = AtomicU64::new(0);
    let read = || Sample::from(Reading::Usec(1_000 * reads.fetch_add(1, Ordering::Relaxed)));
    let (out, used) = watched(&read, &|| Some(64), &|_| {}, || {
        std::thread::sleep(Duration::from_millis(250));
        7
    });
    assert_eq!(out, 7);
    assert!(
        reads.load(Ordering::Relaxed) >= 2,
        "sampled during the work and at its end"
    );
    assert!(used.busy.expect("measured").cpu > Duration::ZERO);
    assert_eq!(used.memory.map(Average::bytes), Some(64));
}

fn sample(slice: Reading, activity: Activity) -> Sample {
    Sample { slice, activity }
}

#[test]
fn two_cases_that_each_burn_a_core_for_a_second_count_two_seconds_of_cpu() {
    // The slice charged only the build; the cases ran outside it and reported their CPU
    // when they ended.
    let t0 = Instant::now();
    let mut tally = Tally::new(t0, Reading::Absent);
    let building = Activity {
        builds_started: 1,
        builds_live: 1,
        ..Activity::default()
    };
    tally.add(at(t0, 100), sample(Reading::Usec(80_000), building));
    let built = Activity {
        builds_live: 0,
        ..building
    };
    tally.add(at(t0, 200), sample(Reading::Usec(90_000), built));
    let running = Activity {
        cases_started: 2,
        cases_live: 2,
        ..built
    };
    tally.add(at(t0, 300), sample(Reading::Usec(90_000), running));
    tally.add(at(t0, 1_200), sample(Reading::Usec(90_000), running));
    let ended = Activity {
        cases_live: 0,
        case_usec: 2_000_000,
        ..running
    };
    tally.add(at(t0, 1_300), sample(Reading::Usec(90_000), ended));
    let busy = tally.busy().expect("measured");
    assert_eq!(busy.cpu, Duration::from_millis(2_090));
    assert_eq!(busy.build_cpu, Duration::from_millis(90));
    // Only the build's intervals can wait: each less the CPU charged in it. The cases'
    // intervals never do.
    assert_eq!(busy.waiting, Duration::from_millis(20 + 90));
    let wall = Duration::from_millis(1_300);
    let width = busy.cpu.as_secs_f64() / wall.as_secs_f64();
    assert!(width > 1.5, "about two cores, not zero: {width}");
}

#[test]
fn a_case_with_no_cpu_reading_or_still_running_leaves_the_span_unknown() {
    let t0 = Instant::now();
    let mut unread = Tally::new(t0, Reading::Absent);
    let ended = Activity {
        cases_started: 1,
        case_unknown: 1,
        ..Activity::default()
    };
    unread.add(at(t0, 100), sample(Reading::Absent, ended));
    assert_eq!(unread.busy(), None, "its CPU was never read");
    let mut running = Tally::new(t0, Reading::Absent);
    let live = Activity {
        cases_started: 1,
        cases_live: 1,
        ..Activity::default()
    };
    running.add(at(t0, 100), sample(Reading::Absent, live));
    assert_eq!(running.busy(), None, "its CPU is not known yet");
    // Cases alone measure a target whose slice never held a process.
    let mut cases_only = Tally::new(t0, Reading::Absent);
    cases_only.add(at(t0, 100), sample(Reading::Absent, live));
    let done = Activity {
        cases_live: 0,
        case_usec: 40_000,
        ..live
    };
    cases_only.add(at(t0, 200), sample(Reading::Absent, done));
    assert_eq!(
        cases_only.busy().map(|b| b.cpu),
        Some(Duration::from_millis(40))
    );
    // An unread slice stays unknown whatever the cases say.
    let mut no_slice = Tally::new(t0, Reading::Unknown);
    no_slice.add(at(t0, 100), sample(Reading::Unknown, done));
    assert_eq!(no_slice.busy(), None);
}

#[test]
fn a_second_pass_counts_only_the_cases_that_ended_in_it() {
    let earlier = Activity {
        cases_started: 3,
        case_usec: 5_000_000,
        ..Activity::default()
    };
    let t0 = Instant::now();
    let mut tally = Tally::new(t0, sample(Reading::Usec(10), earlier));
    let live = Activity {
        cases_started: 4,
        cases_live: 1,
        ..earlier
    };
    tally.add(at(t0, 100), sample(Reading::Usec(10), live));
    let done = Activity {
        cases_live: 0,
        case_usec: 5_250_000,
        ..live
    };
    tally.add(at(t0, 200), sample(Reading::Usec(10), done));
    let busy = tally.busy().expect("measured");
    assert_eq!(busy.cpu, Duration::from_millis(250));
    assert_eq!(busy.waiting, Duration::ZERO, "a case ran throughout");
}

#[test]
fn a_memory_or_a_cpu_that_cannot_be_read_leaves_the_other_known() {
    let there = || Sample::from(Reading::Usec(1));
    let ((), no_memory) = watched(&there, &|| None, &|_| {}, || ());
    assert!(no_memory.busy.is_some() && no_memory.memory.is_none());
    let unread = || Sample::from(Reading::Unknown);
    let work = || std::thread::sleep(Duration::from_millis(5));
    let ((), no_cpu) = watched(&unread, &|| Some(3), &|_| {}, work);
    assert!(no_cpu.busy.is_none());
    assert_eq!(no_cpu.memory.map(Average::bytes), Some(3));
    assert_eq!(no_memory.and(no_cpu), Used::default());
}
