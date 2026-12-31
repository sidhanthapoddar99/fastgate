//! What a run reports from how its runner ended.

use super::*;

/// The exit and the standard error of a run whose runner left `report` and `ended`.
fn finished(report: &str, ended: Ended, interrupted: bool) -> (u8, String) {
    cleaned_up(report, ended, interrupted, Vec::new())
}

/// The same, when retiring the run's private servers then failed with `cleanup`.
fn cleaned_up(
    report: &str,
    ended: Ended,
    interrupted: bool,
    cleanup: Vec<Diagnostic>,
) -> (u8, String) {
    use std::io::Write;
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(report.as_bytes()).unwrap();
    let ctx = Ctx {
        admission: &crate::frame::admission::Waits::new(None),
        live: None,
        run_config: None,
        gate_times: None,
        after_answer: None,
        event_address: None,
        json: false,
        run_worker: None,
        path: vec!["run".into()],
        root: &clap::Command::new("fastgate"),
    };
    let finished = fastgate_queue::Finished {
        ended,
        wall_ms: 0,
        measured: None,
        kernel_memory_peak: None,
        left: 0,
        cap_at_peak: None,
        hard_memory_limit: false,
        memory_max_events: 0,
        temp: None,
        write_cap: None,
        handoff_wait: None,
        unmeasured: None,
        disk_low: None,
        ledger_warning: None,
    };
    let peaks = std::iter::empty();
    let outcome = finish(
        &ctx,
        file,
        (&finished, interrupted, cleanup),
        Vec::new(),
        peaks,
        None,
    );
    let printed = emit::result(false, "run", outcome.map(|settled| settled.outcome));
    (printed.exit, printed.stderr)
}

/// A report that is missing or says another exit is an error, never a pass, and an interrupted run
/// still says it was interrupted.
#[test]
fn a_report_that_proves_nothing_is_refused_and_keeps_an_interrupts_exit() {
    let red = emit::job_failed("run", &[Diagnostic::error(&code::CANCELLED, "red")], 3).stdout;
    for (report, why) in [
        ("", "could not be relayed"),
        (red.as_str(), "contradicts its exit"),
    ] {
        let (exit, stderr) = finished(report, Ended::Exited(Default::default()), false);
        assert_eq!(exit, 3, "{stderr}");
        assert!(stderr.contains(why), "{stderr}");
        let (exit, stderr) = finished(report, Ended::Cancelled(None), true);
        assert_eq!(exit, 130, "{stderr}");
        assert!(stderr.contains(why), "{stderr}");
    }
}

/// A cleanup that failed after the worker is reported on every path: a green report becomes
/// "could not run", any other exit stands, and a report that cannot be read still names it.
#[test]
fn a_failed_cleanup_is_reported_beside_any_report() {
    let cleanup = || vec![Diagnostic::error(&code::CANCELLED, "the servers stayed")];
    let green = emit::job_result("run", Ok(Outcome::new())).stdout;
    let stopped = emit::job_failed("run", &[Diagnostic::error(&code::CANCELLED, "stop")], 130);
    for (report, ended, interrupted, exit) in [
        (green.as_str(), Ended::Exited(Default::default()), false, 3),
        (stopped.stdout.as_str(), Ended::Cancelled(None), true, 130),
        ("", Ended::Exited(Default::default()), false, 3),
    ] {
        let (got, stderr) = cleaned_up(report, ended, interrupted, cleanup());
        assert_eq!(got, exit, "{stderr}");
        assert!(stderr.contains("the servers stayed"), "{stderr}");
    }
}

#[test]
fn a_service_stop_retains_the_highest_reported_leaf_peak() {
    let mut samples = super::peaks::Samples::default();
    samples.observe("api", "child", None, Some("capture".into()));
    assert_eq!(
        samples
            .running("api")
            .map(|(run, _)| run)
            .collect::<Vec<_>>(),
        ["child"]
    );
    samples.observe("api", "child", Some(300), None);
    samples.observe("api", "second", Some(100), None);
    assert!(samples.running("api").next().is_none());
    assert_eq!(samples.peak("api"), Some(300));
}
