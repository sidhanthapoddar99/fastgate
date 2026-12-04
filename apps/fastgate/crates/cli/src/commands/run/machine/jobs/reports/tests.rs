use super::*;
use std::io::Write;

#[test]
fn a_single_text_target_cannot_pass_with_another_jobs_receipt() {
    let mut doc = passing_document();
    doc["run_id"] = json!("another-job");
    assert_refused(doc, false);
}

#[test]
fn a_single_json_target_cannot_pass_with_a_mismatched_row_or_count() {
    let mut foreign = passing_document();
    foreign["targets"][0]["name"] = json!("another-target");
    assert_refused(foreign, true);

    let mut counts = passing_document();
    counts["targets"][0]["cases"]["selected"] = json!(2);
    assert_refused(counts, true);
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

fn assert_refused(document: Value, json: bool) {
    let mut file = tempfile::tempfile().unwrap();
    let worker = JobPacket {
        evidence: None,
        tree: None,
        rust_cases: None,
        timings: Default::default(),
        document,
        text: "summary: passed\n".into(),
        diagnostics: String::new(),
    };
    file.write_all(&serde_json::to_vec(&worker).unwrap())
        .unwrap();
    let checked = Packet::read(
        file,
        (&RunId::new("job").unwrap(), "target"),
        0,
        vec![],
        None,
        None,
        None,
    );
    assert!(matches!(verdict(&checked), Verdict::Unjudged(_)));
    let result = checked.and_then(|report| report.render(json));
    assert!(matches!(result, Err(refusal) if refusal.exit_code() == 3));
}

#[test]
fn a_failed_worker_at_its_cap_and_reporting_enomem_adds_a_rerun_note() {
    let (doc, printed) = cap_failure_document("allocation failed (ENOMEM)", Some(256 << 20));
    let note = doc["diagnostics"][1]["cause"].as_str().expect("cap note");
    assert!(note.contains("256.0 MiB"), "{doc}");
    assert!(note.contains("fastgate queue exec --memory"), "{doc}");
    assert_eq!(doc["diagnostics"][1]["severity"], "warning");
    assert_eq!(doc["next_action"]["note"], note);
    assert!(printed.stdout.contains(&format!("next: {note}")));
    assert!(printed.stderr.contains(note));
    let schema: Value = serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../schemas/commands/run.json"
    )))
    .unwrap();
    let validator = jsonschema::validator_for(&schema["$defs"]["next_action"]).unwrap();
    assert!(validator.is_valid(&doc["next_action"]), "{doc}");
}

#[test]
fn a_failure_without_both_cap_and_enomem_evidence_gets_no_note() {
    for (cause, cap) in [
        ("expected one item", Some(256 << 20)),
        ("unexpected MY_ENOMEM", Some(256 << 20)),
        ("unexpected (os error 120)", Some(256 << 20)),
        ("allocation failed (ENOMEM)", None),
    ] {
        let (doc, printed) = cap_failure_document(cause, cap);
        assert_eq!(doc["diagnostics"].as_array().unwrap().len(), 1);
        assert!(doc["next_action"]["note"].is_null(), "{doc}");
        assert!(!printed.stdout.contains("--memory"));
        assert!(!printed.stderr.contains("--memory"));
    }
}

fn cap_failure_packet(target: &str, part: Option<&str>, cause: &str, cap: Option<u64>) -> Packet {
    let mut file = tempfile::tempfile().unwrap();
    let mut document = passing_document();
    document["ok"] = json!(false);
    document["exit_code"] = json!(1);
    document["targets"][0]["name"] = json!(target);
    document["targets"][0]["status"] = json!("failed");
    document["targets"][0]["log"] = json!(format!("{target}.log"));
    if let Some(part) = part {
        document["targets"][0]["parts"] = json!([
            {"name": part, "status": "failed", "log": format!("{part}.log")}
        ]);
    }
    document["diagnostics"] = json!([{"severity": "error", "cause": cause}]);
    let worker = JobPacket {
        evidence: None,
        tree: None,
        rust_cases: None,
        timings: Default::default(),
        document,
        text: "summary: failed\n".into(),
        diagnostics: String::new(),
    };
    serde_json::to_writer(&mut file, &worker).unwrap();
    let result = Packet::read(
        file,
        (&RunId::new("job").unwrap(), target),
        1,
        vec![],
        None,
        cap,
        None,
    );
    assert!(matches!(verdict(&result), Verdict::Fail));
    result.unwrap()
}

fn cap_failure_document(cause: &str, cap: Option<u64>) -> (Value, Printed) {
    let mut packet = cap_failure_packet("target", None, cause, cap);
    let mut printed = Printed {
        signal: None,
        run_document: None,
        stdout: packet.worker.text,
        stderr: packet.worker.diagnostics,
        exit: packet.exit,
    };
    let doc = &mut packet.worker.document;
    crate::runview::verdict::add(
        &mut printed,
        doc,
        0,
        None,
        0,
        crate::frame::events::Mode::Text,
    );
    assert_eq!(printed.exit, 1);
    assert_eq!(doc["verdict"]["state"], "red");
    assert_eq!(doc["diagnostics"][0]["cause"], cause);
    assert_eq!(doc["next_action"]["location"], "target.log");
    (packet.worker.document, printed)
}

#[test]
fn a_cap_note_follows_only_the_target_whose_job_hit_the_cap() {
    let packets = [
        cap_failure_packet("assertion", None, "expected one item", None),
        cap_failure_packet(
            "allocation",
            None,
            "allocation failed (ENOMEM)",
            Some(256 << 20),
        ),
    ];
    let targets = packets
        .iter()
        .map(|packet| packet.worker.document["targets"][0].clone())
        .collect::<Vec<_>>();
    let diagnostics = collect(&packets, "diagnostics").unwrap();
    for (index, expected) in ["assertion.log", "allocation.log"].into_iter().enumerate() {
        let mut doc = json!({
            "targets": [targets[index], targets[1 - index]],
            "diagnostics": diagnostics,
        });
        let mut printed = Printed {
            signal: None,
            run_document: None,
            stdout: String::new(),
            stderr: String::new(),
            exit: 1,
        };
        crate::runview::verdict::add(
            &mut printed,
            &mut doc,
            0,
            None,
            0,
            crate::frame::events::Mode::Text,
        );
        assert_eq!(printed.exit, 1);
        assert_eq!(doc["verdict"]["state"], "red");
        assert_eq!(doc["next_action"]["location"], expected);
        let warning = doc["diagnostics"][2]["cause"].as_str().unwrap();
        if index == 0 {
            assert!(doc["next_action"]["note"].is_null(), "{doc}");
            assert!(printed.stdout.contains("next: fix assertion.log"));
        } else {
            assert!(warning.contains("target `allocation`"), "{doc}");
            assert_eq!(doc["next_action"]["note"], warning);
        }
    }
}

#[test]
fn a_cap_note_follows_the_reported_failing_part_in_its_target() {
    let packages = [
        cap_failure_packet("suite", Some("first"), "expected one item", None),
        cap_failure_packet(
            "suite",
            Some("second"),
            "Cannot allocate memory (os error 12)",
            Some(256 << 20),
        ),
    ];
    let failures = [part_failure("first"), part_failure("second")];
    let diagnostics = collect(&packages, "diagnostics").unwrap();
    let warning = diagnostics[2]["cause"].as_str().unwrap();
    assert!(
        warning.contains("target `suite` part `second`"),
        "{warning}"
    );
    for (index, failure) in failures.iter().enumerate() {
        let mut doc = json!({"failures": failures, "diagnostics": diagnostics});
        let mut printed = Printed {
            signal: None,
            run_document: None,
            stdout: String::new(),
            stderr: String::new(),
            exit: 1,
        };
        crate::runview::verdict::add(
            &mut printed,
            &mut doc,
            0,
            Some(failure),
            0,
            crate::frame::events::Mode::Json,
        );
        assert_eq!(printed.exit, 1);
        assert_eq!(doc["verdict"]["first_failure"]["case"], failure.case);
        assert_eq!(doc["next_action"]["command"], failure.rerun);
        assert_eq!(
            doc["next_action"]["note"].as_str(),
            (index == 1).then_some(warning),
        );
    }
}

fn part_failure(part: &str) -> crate::runview::failures::Failure {
    crate::runview::failures::Failure {
        target: "suite".into(),
        case: format!("{part}::smoke"),
        status: fastgate_run::verdict::CaseStatus::Failed,
        why: None,
        duration_ms: None,
        retries: None,
        location: None,
        cause: vec!["fixture failure".into()],
        cause_cut: false,
        same_cause: Vec::new(),
        same_cause_count: 0,
        rerun: format!("fastgate run suite --case {part}::smoke"),
        log: format!("{part}.log"),
    }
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
                tree: None,
                rust_cases: None,
                timings: Default::default(),
                document,
                text: String::new(),
                diagnostics: printed,
            },
            exit: 0,
            bytes: 0,
            temp: None,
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
                tree: None,
                rust_cases: None,
                timings: Default::default(),
                document,
                text: String::new(),
                diagnostics: printed,
            },
            exit: 0,
            bytes: 0,
            temp: None,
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

#[test]
fn a_passed_run_that_ends_unsettled_says_so_in_its_document_in_every_mode() {
    use fastgate_diag::codes::cli as code;
    let why = || Diagnostic::error(&code::INTERNAL, "the queue could not verify retirement");
    for json in [false, true] {
        let mut printed = emit::result(json, "run", Ok(Outcome::new()));
        not_green(&mut printed, json, 3, Some(why())).unwrap();
        let doc = if json {
            serde_json::from_str(&printed.stdout).unwrap()
        } else {
            printed
                .run_document
                .clone()
                .expect("a text run keeps its document")
        };
        assert_eq!(printed.exit, 3);
        assert_eq!(doc["ok"], false, "json {json}: {doc}");
        assert_eq!(doc["exit_code"], 3, "json {json}: {doc}");
        let kept = doc["diagnostics"].to_string();
        assert!(
            kept.contains("could not verify retirement"),
            "json {json}: {doc}"
        );
    }
}
