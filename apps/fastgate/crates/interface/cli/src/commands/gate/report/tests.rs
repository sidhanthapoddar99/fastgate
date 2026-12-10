use super::*;

#[test]
fn a_later_refusal_cannot_turn_a_verified_red_rung_into_a_replay() {
    let mut report = Report::new(&Mode::All);
    report.rungs[0] = Row::new(Status::Failed, Duration::ZERO, None, String::new());
    let report = report.refused(fault("the worker could not retire"));
    assert_eq!(report.exit(), 1);
}

/// A passed gate whose lease unit names `limits`, published as text and as JSON.
#[cfg(target_os = "linux")]
fn published(limits: Option<Value>) -> (String, Value) {
    let publish = |json: bool| {
        let mut report = Report::new(&Mode::All);
        report.root = Some(PathBuf::from("/repo"));
        report.lease = Some("fixture".into());
        report.rungs = std::array::from_fn(|_| {
            Row::new(Status::Passed, Duration::from_secs(1), None, String::new())
        });
        report.limits = limits.clone();
        let mut outcome = report.publish(json, Vec::new());
        std::mem::take(&mut outcome.supervised_output().expect("printed").stdout)
    };
    let doc = serde_json::from_str(&publish(true)).expect("the gate's JSON");
    (publish(false), doc)
}

/// The gate's report gives its lease unit's limits, in text before its verdict and in JSON, for
/// every profile that names them, and keeps every byte on a backend that names none.
#[cfg(target_os = "linux")]
#[test]
fn every_profile_reports_its_gate_limits_in_text_and_json() {
    use crate::runview::limits::{field, tests as limits};
    use fastgate_exec::isolation::fake::Profile;
    let schema = limits::validator("gate.json");
    let (bare_text, bare_doc) = published(None);
    for cell in limits::cells() {
        let name = cell.name();
        let (text, doc) = published(field(cell.limits.as_ref()));
        limits::valid(&schema, &doc, &name);
        limits::never_capped(&cell, &format!("{text} {doc}"));
        match &cell.limits {
            None => {
                assert_eq!(text, bare_text, "{name}");
                assert_eq!(doc, bare_doc, "{name}");
            }
            Some(words) => {
                assert_eq!(
                    doc["limits"],
                    serde_json::to_value(words).expect("json"),
                    "{name}"
                );
                assert!(
                    text.ends_with(&format!("{}\nfastgate gate passed (exit 0)\n", words.line)),
                    "{name}: {text}"
                );
            }
        }
    }
    for profile in [Profile::Windows, Profile::Macos] {
        let cell = limits::shown(profile);
        let (text, doc) = published(field(cell.limits.as_ref()));
        let now = format!(
            "--- text ---\n{text}--- json ---\n{}\n",
            serde_json::to_string_pretty(&doc["limits"]).expect("json")
        );
        limits::golden(profile, "gate.txt", &now);
    }
}
