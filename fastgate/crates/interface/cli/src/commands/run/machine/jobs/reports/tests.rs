use super::*;
use std::io::Write;

#[test]
fn a_single_text_target_cannot_pass_with_another_jobs_receipt() {
    let mut doc = passing_document();
    doc["run_id"] = json!("another-job");
    assert_refused(doc);
}

#[test]
fn a_single_json_target_cannot_pass_with_a_mismatched_row_or_count() {
    let mut foreign = passing_document();
    foreign["targets"][0]["name"] = json!("another-target");
    assert_refused(foreign);

    let mut counts = passing_document();
    counts["targets"][0]["cases"]["selected"] = json!(2);
    assert_refused(counts);
}

fn passing_document() -> Value {
    let counts = json!({
        "selected": 1, "passed": 1, "failed": 0, "not_run": 0, "unjudged": 0, "skipped": 0,
    });
    json!({
        "command": "run", "ok": true, "exit_code": 0, "run_id": "job",
        "targets": [{"name": "target", "status": "passed", "cases": counts}],
        "cases": counts,
        "failures": [],
        "diagnostics": [],
    })
}

fn assert_refused(document: Value) {
    let mut file = tempfile::tempfile().unwrap();
    let worker = JobPacket {
        document,
        ..JobPacket::default()
    };
    file.write_all(&serde_json::to_vec(&worker).unwrap())
        .unwrap();
    let checked = Packet::read(file, (&RunId::new("job").unwrap(), "target"), 0);
    assert!(matches!(checked, Err(refusal) if refusal.exit_code() == 3));
}

#[test]
fn a_second_document_refuses_the_named_check() {
    let file = captured_file(&format!("{CAPTURED}{{}}"));
    let checked = Packet::read(file, (&RunId::new("job").unwrap(), "alpha.unit"), 0);
    let Err(refusal) = checked else {
        panic!("a second document passed")
    };
    assert_eq!(refusal.exit_code(), 3);
    let reason = &refusal.0[0];
    assert_eq!(reason.code.id, "FG8011");
    assert!(reason.cause.contains("alpha.unit"), "{}", reason.cause);
    assert!(reason.cause.contains("trailing characters"));
}

/// The packet of a worker that passed and reported `diags`.
fn reporting(diags: &[&Diagnostic]) -> Packet {
    let mut worker = JobPacket {
        document: passing_document(),
        ..JobPacket::default()
    };
    let diags = diags.iter().map(|d| (*d).clone()).collect();
    append_warnings(&mut worker.document, &mut worker.diagnostics, diags).unwrap();
    Packet {
        worker,
        exit: 0,
        bytes: 0,
        timing: None,
        untimed: Vec::new(),
    }
}

#[test]
fn a_warning_every_worker_repeats_is_told_once_and_one_of_its_own_is_kept() {
    let swept = Diagnostic::warning(
        &fastgate_diag::codes::run::CANNOT_START,
        "scratch at /scratch kept 17 runs it could not retire",
    );
    let own = Diagnostic::warning(&fastgate_diag::codes::run::CANNOT_START, "target two only");
    let mut packets = [reporting(&[&swept]), reporting(&[&swept, &own])];
    drop_repeated(&mut packets).unwrap();
    let causes = collect(&packets, "diagnostics")
        .unwrap()
        .iter()
        .map(|d| d["cause"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(causes, [swept.cause.clone(), own.cause.clone()]);
    let printed: String = packets
        .iter()
        .map(|p| p.worker.diagnostics.as_str())
        .collect();
    assert_eq!(printed.matches("kept 17 runs").count(), 1, "{printed}");
    assert_eq!(printed.matches("target two only").count(), 1, "{printed}");
}

#[test]
fn of_one_wait_that_two_workers_tell_the_longer_is_kept() {
    let waited = |ms| Diagnostic {
        waited_ms: Some(ms),
        ..Diagnostic::warning(
            &fastgate_diag::codes::select::TOOL_UNANSWERED,
            "no answer in time",
        )
    };
    let mut packets = [60_000, 120_000, 60_000].map(|ms| reporting(&[&waited(ms)]));
    drop_repeated(&mut packets).unwrap();
    let printed: String = (packets.iter())
        .map(|p| p.worker.diagnostics.as_str())
        .collect();
    assert_eq!(printed, crate::frame::render::text(&waited(120_000)));
    assert!(printed.contains("this run waited 2m00s for it in all"));
    assert_eq!(collect(&packets, "diagnostics").unwrap().len(), 1);
}

#[test]
fn a_repeat_that_is_the_start_of_a_longer_diagnostic_never_cuts_it() {
    let code = &fastgate_diag::codes::run::CANNOT_START;
    let short = Diagnostic::warning(code, "scratch kept 1 run");
    let long = Diagnostic::warning(code, "scratch kept 1 run").note("with a note");
    let mut packets = [reporting(&[&short]), reporting(&[&long, &short])];
    drop_repeated(&mut packets).unwrap();
    let second = &packets[1].worker.diagnostics;
    assert_eq!(*second, crate::frame::render::text(&long), "{second}");
    assert_eq!(collect(&packets, "diagnostics").unwrap().len(), 2);
}

/// A leaf report as a real three-target run wrote it: its document, case evidence and pending
/// timing rows, exactly as the coordinator read them.
const CAPTURED: &str = include_str!("leaf-report.json");

fn captured_file(text: &str) -> File {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(text.as_bytes()).unwrap();
    file
}

/// The report's size without its timing rows, measured the way the coordinator always has: by
/// rendering it again.
fn rendered_without_timings(text: &str) -> usize {
    let (mut packet, _) = emit::read_job_packet(captured_file(text)).unwrap();
    packet.timings = JobTimings::None;
    emit::bounded_json(&packet, JOB_REPORT_LIMIT).unwrap().len()
}

#[test]
fn a_captured_leaf_report_reads_back_to_the_same_bytes() {
    let (packet, bytes) = emit::read_job_packet(captured_file(CAPTURED)).unwrap();
    assert_eq!(bytes, CAPTURED.len());
    assert!(matches!(packet.timings, JobTimings::Pending(_)));
    assert_eq!(
        emit::bounded_json(&packet, JOB_REPORT_LIMIT).unwrap(),
        as_this_clock_keeps(CAPTURED)
    );
}

/// The capture as this platform's clock keeps it: its one start time holds nanoseconds, and a
/// clock that counts in coarser steps, such as Windows' 100 ns, reads it back rounded down.
fn as_this_clock_keeps(captured: &str) -> String {
    const NANOS: u32 = 510_471_128;
    let start = std::time::UNIX_EPOCH + std::time::Duration::new(1_796_836_498, NANOS);
    let kept = start
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .subsec_nanos();
    captured.replace(
        &format!("\"nanos_since_epoch\": {NANOS}"),
        &format!("\"nanos_since_epoch\": {kept}"),
    )
}

#[test]
fn a_leaf_report_with_timings_is_sized_without_rendering_it_again() {
    let expected = rendered_without_timings(CAPTURED);
    let rendered = emit::texts::count();
    let packet = Packet::read(
        captured_file(CAPTURED),
        (&RunId::new("1a25bcd1c15-271a40-0").unwrap(), "a"),
        0,
    )
    .unwrap();
    assert_eq!(
        emit::texts::count(),
        rendered,
        "the report was rendered again"
    );
    assert_eq!(packet.bytes, expected);
    let (_, timing_bytes) = packet.timing.as_ref().expect("the timing rows match");
    assert_eq!(*timing_bytes, CAPTURED.len() - expected);
}

#[test]
fn a_report_whose_timings_were_omitted_is_sized_without_rendering_it_again() {
    let mut value: Value = serde_json::from_str(CAPTURED).unwrap();
    value["timings"] = json!({"state": "omitted"});
    let text = serde_json::to_string_pretty(&value).unwrap() + "\n";
    let expected = rendered_without_timings(&text);
    let rendered = emit::texts::count();
    let (packet, bytes) = emit::read_job_packet(captured_file(&text)).unwrap();
    assert_eq!(
        emit::texts::count(),
        rendered,
        "the report was rendered again"
    );
    assert!(matches!(packet.timings, JobTimings::Omitted));
    assert_eq!(bytes, expected);
}
