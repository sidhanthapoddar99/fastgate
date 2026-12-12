use super::*;

#[test]
fn pressure_reads_avg10_and_any_full_signal_makes_the_machine_over_full() {
    let text = "some avg10=61.20 avg60=3.00 avg300=1.00 total=1\nfull avg10=0.00 avg60=0.00 avg300=0.00 total=0\n";
    assert_eq!(host::avg10(text, "some"), Some(61.2));
    assert_eq!(host::avg10(text, "full"), Some(0.0));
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
        window: Some(busy),
        ..Records::default()
    });
    forget_window(&seen);
    let s = seen.lock().expect("lock");
    assert_eq!(s.window, Some(Seen::default()));
    assert_eq!(s.run, busy);
}

#[test]
fn a_window_reset_waits_for_a_sample_that_has_begun() {
    let seen = Mutex::new(Records::default());
    forget_window(&seen);
    std::thread::scope(|threads| {
        let (started, wait) = std::sync::mpsc::channel();
        let (finish, ready) = std::sync::mpsc::channel();
        let worker = threads.spawn(|| {
            record(&seen, move |_| {
                started.send(()).expect("started");
                ready.recv().expect("continue");
                Ok((3.0, true))
            })
        });
        wait.recv().expect("in flight");
        let (starting, taking) = std::sync::mpsc::channel();
        let seen = &seen;
        let snapshot = threads.spawn(move || {
            starting.send(()).expect("snapshot requested");
            take_window(seen, |_| Ok((0.1, false)))
        });
        taking.recv().expect("read target snapshot");
        assert!(seen.try_lock().is_err(), "the snapshot must wait");
        finish.send(()).expect("finish");
        worker.join().expect("sample");
        assert!(
            snapshot.join().expect("snapshot").over_full,
            "the target's final snapshot includes the in-flight sample"
        );
    });
    forget_window(&seen);
    let s = seen.lock().expect("record");
    assert_eq!(s.window, Some(Seen::default()));
    assert!(s.run.over_full);
}

#[test]
fn the_watch_reads_the_load() {
    let w = LoadWatch::start().expect("start watcher");
    std::thread::sleep(Duration::from_millis(50));
    let seen = w.stop();
    // A host that keeps no load average reads none rather than a guess.
    if kept_here() {
        assert!(seen.load_max.is_some(), "{seen:?}");
    } else {
        assert_eq!(seen.load_probed(), Probed::Known(None));
        assert_eq!(seen.over_full_probed(), Probed::Known(None));
    }
}

#[test]
fn a_reading_the_host_keeps_is_known_or_unread_and_one_it_lacks_does_not_apply() {
    let calm = Seen {
        load_max: Some(0.5),
        over_full: false,
        unread: false,
    };
    let missed = Seen {
        unread: true,
        ..calm
    };
    let full = Seen {
        over_full: true,
        ..calm
    };
    assert_eq!(calm.over_full_on(true), Probed::Known(Some(false)));
    assert_eq!(full.over_full_on(true), Probed::Known(Some(true)));
    assert!(matches!(missed.over_full_on(true), Probed::Unread(_)));
    assert_eq!(calm.load_on(true), Probed::Known(Some(0.5)));
    assert!(matches!(missed.load_on(true), Probed::Unread(_)));
    assert!(matches!(Seen::default().load_on(true), Probed::Unread(_)));
    for seen in [calm, missed, full] {
        assert_eq!(seen.over_full_on(false), Probed::Known(None));
        assert_eq!(seen.load_on(false), Probed::Known(None));
    }
}

#[test]
fn a_window_whose_load_could_not_be_read_is_never_taken_for_a_calm_one() {
    let seen = Mutex::new(Records::default());
    forget_window(&seen);
    record(&seen, |_| Ok((0.1, false)));
    assert_eq!(
        seen.lock()
            .expect("lock")
            .window
            .expect("window")
            .pressure(),
        Ok(false)
    );
    record(&seen, |_| Err(()));
    let s = *seen.lock().expect("lock");
    assert!(
        s.window.expect("window").pressure().is_err() && !s.window.expect("window").over_full,
        "{s:?}"
    );
    assert!(s.run.unread, "the run keeps it too");
}
