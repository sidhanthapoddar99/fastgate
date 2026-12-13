use super::*;

const CAPTURED: &str = include_str!("../../commands/run/machine/jobs/reports/leaf-report.json");

#[test]
fn the_size_check_counts_and_refuses_at_the_same_byte_as_the_text() {
    let doc = json!({
        "name": "a \"quoted\" \u{e9}\n target",
        "wall_ms": 50.371694000000005,
        "rows": [1, 2.5, null, true, {"nested": []}],
        "empty": {},
    });
    let text = bounded_json(&doc, usize::MAX).unwrap();
    let len = text.len();
    assert_eq!(bounded_json_len(&doc, usize::MAX).unwrap(), len);
    assert_eq!(bounded_json_len(&doc, len + 1).unwrap(), len);
    assert_eq!(bounded_json(&doc, len + 1).unwrap(), text);
    let refused = bounded_json_len(&doc, len).unwrap_err().to_string();
    assert_eq!(refused, bounded_json(&doc, len).unwrap_err().to_string());
    let early = bounded_json_len(&doc, 10).unwrap_err().to_string();
    assert_eq!(early, bounded_json(&doc, 10).unwrap_err().to_string());
}

#[test]
fn timings_too_large_for_the_packet_are_omitted_after_one_size_check_without_a_text() {
    let mut packet: JobPacket = serde_json::from_str(CAPTURED).unwrap();
    let JobTimings::Pending(rows) = &mut packet.timings else {
        panic!("the captured report carries timing rows");
    };
    let row = rows.cases[0].clone();
    while rows.cases.len() * 256 <= JOB_REPORT_LIMIT {
        rows.cases.push(row.clone());
    }
    let document = packet.document.clone();
    let rendered = texts::count();
    let encoded = encode_job(&mut packet).unwrap();
    // One text that did not fit, and the one sent; the check between them only counts.
    assert_eq!(texts::count() - rendered, 2);
    let sent: JobPacket = serde_json::from_str(&encoded).unwrap();
    assert!(matches!(sent.timings, JobTimings::Omitted));
    assert_eq!(sent.document, document);
}

fn synthetic_stage(i: usize) -> fastgate_base::trace::StageSpan {
    fastgate_base::trace::StageSpan {
        name: format!("stage_{i}"),
        process: fastgate_base::trace::ProcessRole::Worker,
        target: Some("t".into()),
        start_ms: 0.0,
        end_ms: 1.0,
        total_ms: None,
        calls: None,
    }
}

/// `base` with `pad` more bytes of diagnostics, carrying `trace`.
fn padded(base: &JobPacket, pad: usize, trace: &fastgate_base::trace::TracePacket) -> JobPacket {
    let mut packet: JobPacket =
        serde_json::from_value(serde_json::to_value(base).unwrap()).unwrap();
    packet.diagnostics.push_str(&"x".repeat(pad));
    packet.trace = trace.clone();
    packet
}

/// Whether `base` padded by `pad` encodes. With `trace` and without it, it encodes or not alike,
/// and a reader finds the same document, the same timings state and the same size.
fn encodes_alike(
    base: &JobPacket,
    pad: usize,
    trace: &fastgate_base::trace::TracePacket,
    (report_limit, packet_limit): (usize, usize),
) -> bool {
    let [plain, traced] = [&Default::default(), trace].map(|trace| {
        let mut packet = padded(base, pad, trace);
        let encoded = encode_job_with_limit(&mut packet, report_limit, packet_limit).ok()?;
        let (sent, bytes) =
            parse_job_packet_with_limit(encoded.as_bytes(), report_limit, packet_limit).unwrap();
        Some((sent.document, std::mem::discriminant(&sent.timings), bytes))
    });
    assert_eq!(traced, plain, "mismatch at pad={pad}");
    plain.is_some()
}

#[test]
fn trace_is_omitted_before_failure_output() {
    let mut packet: JobPacket = serde_json::from_str(CAPTURED).unwrap();
    packet.timings = JobTimings::None;
    packet.document["failure_output"] = json!({
        "cases": [{"case": "c", "target": "t", "text": "a".repeat(2048)}],
        "bytes_dropped": 0,
    });
    packet.diagnostics = "x".repeat(JOB_REPORT_LIMIT - 64 * 1024);
    for i in 0..800 {
        packet.trace.stages.push(synthetic_stage(i));
    }
    packet.trace.counts.config_loads = 2;
    let encoded = encode_job(&mut packet).unwrap();
    let (sent, _) = parse_job_packet(encoded.as_bytes()).unwrap();
    assert_eq!(
        sent.document["failure_output"]["cases"][0]["text"]
            .as_str()
            .unwrap()
            .len(),
        2048
    );
    assert!(sent.trace.stages.is_empty());
    assert!(sent.trace.counts.is_zero());
    assert!(sent.trace.omitted);
}

#[test]
fn trace_never_displaces_timings_omission_marker() {
    let mut packet: JobPacket = serde_json::from_str(CAPTURED).unwrap();
    let JobTimings::Pending(rows) = &mut packet.timings else {
        panic!("the captured report carries timing rows");
    };
    let row = rows.cases[0].clone();
    while rows.cases.len() * 256 <= JOB_REPORT_LIMIT {
        rows.cases.push(row.clone());
    }
    let mut bare = padded(&packet, 0, &Default::default());
    bare.timings = JobTimings::None;
    let without_timings = bounded_json_len(&bare, JOB_REPORT_LIMIT).unwrap();
    packet.diagnostics = "x".repeat(JOB_REPORT_LIMIT - without_timings - 10);
    packet.trace.stages.push(synthetic_stage(0));
    packet.trace.counts.config_loads = 1;
    let encoded = encode_job(&mut packet).unwrap();
    let (sent, report_bytes) = parse_job_packet(encoded.as_bytes()).unwrap();
    assert!(matches!(sent.timings, JobTimings::Omitted));
    assert!(sent.trace.omitted);
    assert!(report_bytes <= JOB_REPORT_LIMIT);
}

#[test]
fn encode_job_sweep_trace_never_displaces_failure_output_or_timings() {
    let mut base: JobPacket = serde_json::from_str(CAPTURED).unwrap();
    if let JobTimings::Pending(rows) = &mut base.timings {
        rows.cases.truncate(1);
    } else {
        panic!("the captured report carries timing rows");
    }
    base.document["failure_output"] = json!({
        "cases": [{"case": "c", "target": "t", "text": "f".repeat(160)}],
        "bytes_dropped": 0,
    });
    let base_len = bounded_json_len(&base, usize::MAX).unwrap();
    let report_limit = base_len + 400;
    let packet_limit = report_limit + 128;
    let mut trace = fastgate_base::trace::TracePacket::default();
    trace.stages.push(synthetic_stage(0));
    trace.counts.config_loads = 3;
    trace.counts.git_processes = 14;
    // Sweep byte-by-byte across 700 bytes spanning full fit, failure_output omission,
    // timings omission, and past-limit refusal.
    for pad in 150..=850 {
        encodes_alike(&base, pad, &trace, (report_limit, packet_limit));
    }
    // Also verify the production JOB_REPORT_LIMIT / JOB_PACKET_LIMIT boundary directly.
    let full_fit = JOB_REPORT_LIMIT - base_len;
    for pad in [full_fit - 1, full_fit + 100, full_fit + 250] {
        let limits = (JOB_REPORT_LIMIT, JOB_PACKET_LIMIT);
        assert!(encodes_alike(&base, pad, &trace, limits), "pad={pad}");
    }
}

#[test]
fn a_failures_document_is_what_its_printed_json_parses_to() {
    let diags = [
        Diagnostic::error(&code::INTERNAL, "why").note("a \"quoted\" note"),
        Diagnostic::warning(&code::OUTPUT, "also"),
    ];
    for diags in [&diags[..], &[]] {
        let printed = failed(true, "run", diags, 3);
        let parsed: Value = serde_json::from_str(&printed.stdout).unwrap();
        assert_eq!(diagnostics_envelope("run", diags, 3), parsed);
    }
}
