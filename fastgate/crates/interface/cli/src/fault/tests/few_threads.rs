//! A run that fastgate's own count kept on few threads for most of its tests.

use super::super::Kind;
use super::{GIB, NONE, Times, kinds, worked};
use fastgate_base::widths::{Cores, FewThreads};

/// A run of 200 s with these stages that had few threads in these times, from and until which second
/// each. The looks that note one have ruled every other reason out.
fn few(stages: &[(&str, f64, f64)], times: &[(u64, u64)]) -> Times {
    let few = |(threads, (from, until)): (u32, &(u64, u64))| FewThreads {
        from_ms: from * 1000,
        until_ms: until * 1000,
        threads,
        most: 16,
        idle: Cores::of(12.0),
        free_bytes: 20 * GIB,
        test_bytes: GIB / 2,
    };
    let mut run = worked(200, stages);
    let widths = run.widths.as_mut().expect("widths");
    widths.few_threads = (3..).zip(times).map(few).collect();
    run
}

/// Its tests ran for 160 s.
const TESTS: [(&str, f64, f64); 2] = [("build_compile_link", 0.0, 20.0), ("test_run", 20.0, 180.0)];

#[test]
fn most_of_the_tests_on_few_threads_with_room_for_more_is_a_fault() {
    let [found] = few(&TESTS, &[(30, 125)])
        .faults("run")
        .try_into()
        .expect("one");
    assert_eq!(found.kind, Kind::FewThreads);
    let title = "A run had 3 of 16 threads for 1m35s although cores and memory for more were free";
    assert_eq!(found.title, title);
    let told = "Checks or tests that were ready waited for a thread all that time, which is most of \
                the 2m40s in which its tests ran. At a look 12 cores were idle and 20.0 GiB of \
                memory was free, and one of its tests used 512.0 MiB. No limit of the user, no other \
                run and no busy program beside it kept it from more.";
    assert_eq!(found.happened, format!("{title}. {told}"));

    let [found] = few(&TESTS, &[(20, 60), (100, 160)])
        .faults("gate")
        .try_into()
        .expect("one");
    let title = "A gate had 4 of 16 threads for 1m40s although cores and memory for more were free";
    assert_eq!(found.title, title, "the times add up, the longest is told");
}

#[test]
fn few_threads_for_a_short_time_or_beside_the_tests_is_no_fault() {
    let short = [("test_run", 20.0, 100.0)];
    for (why, run) in [
        ("it had its threads", few(&TESTS, &[])),
        ("59 seconds", few(&short, &[(30, 89)])),
        ("half of its tests", few(&TESTS, &[(30, 110)])),
        (
            "its build",
            few(&[("build_compile_link", 0.0, 150.0)], &[(0, 150)]),
        ),
        (
            "before its tests",
            few(&[("test_run", 110.0, 200.0)], &[(20, 150)]),
        ),
    ] {
        assert_eq!(kinds(&run.faults("run")), NONE, "{why}");
    }
    let change = |change: fn(&mut Times)| {
        let mut run = few(&TESTS, &[(30, 125)]);
        change(&mut run);
        kinds(&run.faults("run"))
    };
    assert_eq!(change(|_| ()), [Kind::FewThreads]);
    assert_eq!(change(|run| run.stages = None), NONE, "a stage is lost");
    assert_eq!(change(|run| run.widths = None), NONE);
    let lost = |run: &mut Times| run.widths.as_mut().expect("widths").left_out = 1;
    assert_eq!(change(lost), NONE, "a change of its threads is lost");
}
