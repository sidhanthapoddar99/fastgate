use super::*;

#[test]
fn no_queue_reserves_nothing_and_says_so() {
    let share = NoQueue
        .reserve(&Need {
            threads: 2,
            connections: 0,
        })
        .expect("share");
    assert_eq!(share.queue(), "none");
    assert!((1..=2).contains(&share.width()));
}

#[test]
fn pressure_reads_avg10_and_any_full_signal_makes_the_machine_over_full() {
    let text = "some avg10=61.20 avg60=3.00 avg300=1.00 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n";
    assert_eq!(avg10(text, "some"), Some(61.2));
    assert_eq!(avg10(text, "full"), Some(0.0));
    assert!(
        over_full(Some(0.2), Some(0.5), Some(61.2), Some(0.0)),
        "a CPU burst the load average has not seen"
    );
    assert!(over_full(None, None, None, Some(10.0)));
    assert!(!over_full(Some(0.2), Some(0.5), Some(5.0), Some(0.0)));
    assert!(
        !over_full(None, None, None, None),
        "no reading says nothing"
    );
}

#[test]
fn a_new_window_forgets_the_last_targets_load_and_the_run_keeps_it() {
    let busy = Seen {
        load_max: Some(3.0),
        over_full: true,
        unread: false,
    };
    let seen = Mutex::new(Records {
        run: busy,
        window: busy,
        generation: 0,
    });
    forget_window(&seen);
    let s = seen.lock().expect("lock");
    assert_eq!(s.window, Seen::default());
    assert_eq!(s.run, busy);
}

#[test]
fn a_sample_begun_before_a_new_window_counts_for_the_run_alone() {
    let seen = Mutex::new(Records::default());
    let begun = seen.lock().expect("lock").generation;
    forget_window(&seen);
    add(&seen, begun, Some(3.0), true, false);
    let s = *seen.lock().expect("lock");
    assert_eq!(s.window, Seen::default(), "the new window is not charged");
    assert!(
        s.run.over_full && s.run.load_max == Some(3.0),
        "the run keeps it"
    );
    add(&seen, s.generation, Some(0.5), false, false);
    assert_eq!(seen.lock().expect("lock").window.load_max, Some(0.5));
}

#[test]
fn the_watch_reads_the_load() {
    let w = LoadWatch::start();
    std::thread::sleep(Duration::from_millis(50));
    assert!(w.stop().load_max.is_some());
}

#[test]
fn a_window_whose_load_could_not_be_read_is_never_taken_for_a_calm_one() {
    let seen = Mutex::new(Records::default());
    add(&seen, 0, Some(0.1), false, false);
    assert!(!seen.lock().expect("lock").window.busy_or_unknown());
    add(&seen, 0, None, false, true);
    let s = *seen.lock().expect("lock");
    assert!(s.window.busy_or_unknown() && !s.window.over_full, "{s:?}");
    assert!(s.run.unread, "the run keeps it too");
}
