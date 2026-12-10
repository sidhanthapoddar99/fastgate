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

/// A worker's limits reach the supervisor's report: the worker's report, as written and read back
/// across the process line, gives the supervisor the limits a profile that names them reported,
/// which its text and JSON then show; a worker with none leaves the supervisor's report bare.
#[cfg(target_os = "linux")]
#[test]
fn the_workers_limits_carry_to_the_supervisors_report() {
    use crate::runview::limits::{field, tests as limits};
    use fastgate_exec::isolation::fake::Profile;
    let fixture = |limits: Option<Value>| {
        let mut report = Report::new(&Mode::All);
        report.root = Some(PathBuf::from("/repo"));
        report.lease = Some("fixture".into());
        report.rungs = std::array::from_fn(|_| {
            Row::new(Status::Passed, Duration::from_secs(1), None, String::new())
        });
        report.limits = limits;
        report
    };
    let carried = |limits: Option<Value>| {
        let wire = serde_json::to_vec(&fixture(limits)).expect("the worker's report");
        let worker: Report = serde_json::from_slice(&wire).expect("read back");
        let mut supervisor = fixture(None);
        supervisor
            .complete_worker(worker, 0)
            .expect("a consistent worker");
        let json = supervisor.limits.clone();
        let mut outcome = supervisor.publish(false, Vec::new());
        let text = std::mem::take(&mut outcome.supervised_output().expect("printed").stdout);
        (json, text)
    };
    let cell = limits::shown(Profile::Windows);
    let words = cell.limits.as_ref().expect("Windows names its limits");
    let (json, text) = carried(field(Some(words)));
    assert_eq!(json, field(Some(words)));
    assert!(
        text.ends_with(&format!("{}\nfastgate gate passed (exit 0)\n", words.line)),
        "{text}"
    );
    let (json, text) = carried(None);
    assert_eq!(json, None);
    assert_eq!(text, published(None).0);
}
