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

#[test]
fn trace_is_omitted_before_failure_output() {
    let mut packet: JobPacket = serde_json::from_str(CAPTURED).unwrap();
    packet.timings = JobTimings::None;
    packet.document["failure_output"] = json!({
        "cases": [{"case": "c", "target": "t", "text": "a".repeat(2048)}],
        "bytes_dropped": 0,
    });
    packet.text = "x".repeat(JOB_REPORT_LIMIT - 64 * 1024);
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
    let without_timings = bounded_json_len(
        &JobPacket {
            document: packet.document.clone(),
            text: packet.text.clone(),
            diagnostics: packet.diagnostics.clone(),
            evidence: packet.evidence.clone(),
            timings: JobTimings::None,
            trace: Default::default(),
        },
        JOB_REPORT_LIMIT,
    )
    .unwrap();
    packet
        .text
        .push_str(&"x".repeat(JOB_REPORT_LIMIT - without_timings - 10));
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
        let mut plain = JobPacket {
            document: base.document.clone(),
            text: format!("{}{}", base.text, "x".repeat(pad)),
            diagnostics: base.diagnostics.clone(),
            evidence: base.evidence.clone(),
            timings: serde_json::from_value(serde_json::to_value(&base.timings).unwrap()).unwrap(),
            trace: Default::default(),
        };
        let mut traced = JobPacket {
            document: base.document.clone(),
            text: plain.text.clone(),
            diagnostics: base.diagnostics.clone(),
            evidence: base.evidence.clone(),
            timings: serde_json::from_value(serde_json::to_value(&base.timings).unwrap()).unwrap(),
            trace: trace.clone(),
        };
        let res_plain = encode_job_with_limit(&mut plain, report_limit, packet_limit);
        let res_traced = encode_job_with_limit(&mut traced, report_limit, packet_limit);
        assert_eq!(
            res_traced.is_ok(),
            res_plain.is_ok(),
            "ok mismatch at pad={pad}"
        );
        if let (Ok(enc_plain), Ok(enc_traced)) = (res_plain, res_traced) {
            let (sent_plain, bytes_plain) =
                parse_job_packet_with_limit(enc_plain.as_bytes(), report_limit, packet_limit)
                    .unwrap();
            let (sent_traced, bytes_traced) =
                parse_job_packet_with_limit(enc_traced.as_bytes(), report_limit, packet_limit)
                    .unwrap();
            assert_eq!(
                sent_traced.document, sent_plain.document,
                "document mismatch at pad={pad}"
            );
            assert_eq!(
                std::mem::discriminant(&sent_traced.timings),
                std::mem::discriminant(&sent_plain.timings),
                "timings state mismatch at pad={pad}"
            );
            assert_eq!(
                bytes_traced, bytes_plain,
                "report_bytes mismatch at pad={pad}"
            );
        }
    }
    // Also verify the production JOB_REPORT_LIMIT / JOB_PACKET_LIMIT boundary directly.
    let full_fit = JOB_REPORT_LIMIT - base_len;
    for pad in [full_fit - 1, full_fit + 100, full_fit + 250] {
        let mut plain = JobPacket {
            document: base.document.clone(),
            text: format!("{}{}", base.text, "x".repeat(pad)),
            diagnostics: base.diagnostics.clone(),
            evidence: base.evidence.clone(),
            timings: serde_json::from_value(serde_json::to_value(&base.timings).unwrap()).unwrap(),
            trace: Default::default(),
        };
        let mut traced = JobPacket {
            document: base.document.clone(),
            text: plain.text.clone(),
            diagnostics: base.diagnostics.clone(),
            evidence: base.evidence.clone(),
            timings: serde_json::from_value(serde_json::to_value(&base.timings).unwrap()).unwrap(),
            trace: trace.clone(),
        };
        let enc_plain = encode_job(&mut plain).unwrap();
        let enc_traced = encode_job(&mut traced).unwrap();
        let (sent_plain, bytes_plain) = parse_job_packet(enc_plain.as_bytes()).unwrap();
        let (sent_traced, bytes_traced) = parse_job_packet(enc_traced.as_bytes()).unwrap();
        assert_eq!(
            sent_traced.document, sent_plain.document,
            "prod document mismatch at pad={pad}"
        );
        assert_eq!(
            std::mem::discriminant(&sent_traced.timings),
            std::mem::discriminant(&sent_plain.timings),
            "prod timings mismatch at pad={pad}"
        );
        assert_eq!(
            bytes_traced, bytes_plain,
            "prod bytes mismatch at pad={pad}"
        );
    }
}
