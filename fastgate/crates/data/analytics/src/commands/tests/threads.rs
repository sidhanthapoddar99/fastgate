//! The threads that a command was allowed, which its processor time is a share of.

use super::{NOON, command, cost};
use crate::commands::{Command, Parts};
use fastgate_base::widths::{Kind, Width, Widths};
use std::time::Duration;

fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// 100 s, of them 10 s in line, and then with these numbers of threads, each from this second on.
fn ran(threads: &[(u64, u32)]) -> Command {
    let mut c = command("a", NOON);
    c.targets = vec![cost("t", Ok(0))];
    c.whole = secs(100);
    c.parts = Ok(Parts {
        waited: secs(10),
        ready: Duration::ZERO,
        built: Duration::ZERO,
        tested: secs(90),
        finished: Duration::ZERO,
    });
    c.grant_threads = threads.first().map(|(_, threads)| *threads);
    let mut widths = Widths::default();
    for &(second, threads) in threads {
        widths.push(Width {
            kind: match widths.entries.len() {
                0 => Kind::Started,
                _ => Kind::Changed,
            },
            at_ms: second * 1000,
            threads,
            memory_bytes: 1,
            runner_memory_bytes: None,
            service_memory_bytes: None,
            queue_saw: None,
        });
    }
    c.widths = Some(widths);
    c
}

#[test]
fn a_command_was_allowed_the_threads_that_it_had_at_each_moment() {
    // 4 for 90 s, 4 for 30 s and 12 for 60 s, and 12 for 30 s and 4 for 60 s.
    let told = [&[(10, 4)][..], &[(10, 4), (40, 12)], &[(10, 12), (40, 4)]].map(|threads| {
        let c = ran(threads);
        assert!(!c.lacks_threads(), "{threads:?}");
        c.thread_time()
    });
    assert_eq!(told, [360, 840, 600].map(|n| Some(secs(n))));
}

#[test]
fn a_command_that_does_not_say_how_its_threads_changed_has_no_thread_time() {
    let whole = ran(&[(10, 4), (40, 12)]);
    let mut untold = whole.clone();
    untold.widths = None;
    let mut cut = whole.clone();
    cut.widths.as_mut().expect("its widths").left_out = 1;
    for c in [&untold, &cut] {
        assert!(c.lacks_threads(), "{c:?}");
        assert_eq!(c.thread_time(), None, "{c:?}");
    }
    // Nobody knows how much of its time it stood in line.
    let mut no_parts = whole;
    no_parts.parts = Err("the run was stopped".into());
    assert_eq!(no_parts.thread_time(), None);
    // One that reused every pass asked for no threads.
    let reused = command("b", NOON);
    assert!(!reused.lacks_threads());
    assert_eq!(reused.thread_time(), Some(Duration::ZERO));
}
