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
