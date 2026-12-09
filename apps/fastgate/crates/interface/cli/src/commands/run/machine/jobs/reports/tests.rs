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
        evidence: None,

        timings: Default::default(),
        document,
        text: "summary: passed\n".into(),
        diagnostics: String::new(),
    };
    file.write_all(&serde_json::to_vec(&worker).unwrap())
        .unwrap();
    let checked = Packet::read(file, (&RunId::new("job").unwrap(), "target"), 0);
    assert!(matches!(checked, Err(refusal) if refusal.exit_code() == 3));
}

#[test]
fn a_warning_every_worker_repeats_is_told_once_and_one_of_its_own_is_kept() {
    let swept = Diagnostic::warning(
        &fastgate_diag::codes::run::CANNOT_START,
        "scratch at /scratch kept 17 runs it could not retire",
    );
    let own = Diagnostic::warning(&fastgate_diag::codes::run::CANNOT_START, "target two only");
    let packet = |diags: &[&Diagnostic]| {
        let mut document = passing_document();
        let mut printed = String::new();
        append_warnings(
            &mut document,
            &mut printed,
            diags.iter().map(|d| (*d).clone()).collect(),
        )
        .unwrap();
        Packet {
            worker: JobPacket {
                evidence: None,

                timings: Default::default(),
                document,
                text: String::new(),
                diagnostics: printed,
            },
            exit: 0,
            bytes: 0,
            timing: None,
        }
    };
    let mut packets = [packet(&[&swept]), packet(&[&swept, &own])];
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
fn a_repeat_that_is_the_start_of_a_longer_diagnostic_never_cuts_it() {
    let code = &fastgate_diag::codes::run::CANNOT_START;
    let short = Diagnostic::warning(code, "scratch kept 1 run");
    let long = Diagnostic::warning(code, "scratch kept 1 run").note("with a note");
    let packet = |diags: Vec<Diagnostic>| {
        let mut document = passing_document();
        let mut printed = String::new();
        append_warnings(&mut document, &mut printed, diags).unwrap();
        Packet {
            worker: JobPacket {
                evidence: None,

                timings: Default::default(),
                document,
                text: String::new(),
                diagnostics: printed,
            },
            exit: 0,
            bytes: 0,
            timing: None,
        }
    };
    let mut packets = [
        packet(vec![short.clone()]),
        packet(vec![long.clone(), short.clone()]),
    ];
    drop_repeated(&mut packets).unwrap();
    let second = &packets[1].worker.diagnostics;
    assert_eq!(*second, fastgate_diag::render::text(&long), "{second}");
    assert_eq!(collect(&packets, "diagnostics").unwrap().len(), 2);
}
