//! What a run reports from how its runner ended.

use super::*;

/// A kill at the memory budget gets its own code, apart from the write cap and the memory floor.
#[test]
fn a_budget_kill_is_reported_under_its_own_code() {
    use fastgate_queue::launch::{MEMORY_BUDGET_KILLED, WRITE_CAP_EXCEEDED};
    let budget = format!("{MEMORY_BUDGET_KILLED}: fastgate sampled a footprint of 1.0 GiB");
    assert_eq!(retirement_code(&budget).id, code::MEMORY_BUDGET_KILLED.id);
    let cap = format!("{WRITE_CAP_EXCEEDED}: observed 9 bytes, limit 1");
    assert_eq!(retirement_code(&cap).id, code::COMMAND_NOT_RUN.id);
    assert_eq!(
        retirement_code("the floor stopped holding").id,
        code::FLOOR_BROKEN.id
    );
}

/// The exit and the standard error of a run whose runner left `report` and `ended`.
fn finished(report: &str, ended: Ended, interrupted: bool) -> (u8, String) {
    use std::io::Write;
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(report.as_bytes()).unwrap();
    let ctx = Ctx {
        admission: &crate::frame::admission::Waits::new(None),
        live: None,
        run_config: None,
        insight_receipts: None,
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
    };
    let peaks = std::iter::empty();
    let outcome = finish(&ctx, file, (&finished, interrupted), Vec::new(), peaks);
    let printed = emit::result(false, "run", outcome.map(|(outcome, _)| outcome));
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
