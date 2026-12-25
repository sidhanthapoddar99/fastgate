use crate::common::{Sample, code, stdout};
use std::fs;

#[test]
fn doctor_shows_an_accounting_source_without_writing() {
    let s = Sample::without_home();
    let (doc, out) = s.json(&["doctor"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert!(matches!(
        doc["io"]["source"].as_str(),
        Some("io.stat" | "getrusage")
    ));
    assert_eq!(doc["io"]["applied"], false);
    assert_eq!(doc["ram_builds"]["mode"], "disk");
    assert!(doc["ram_builds"]["budget_source"].is_null());
    assert_eq!(doc["ram_builds"]["effective_bytes"], 0);
    assert!(doc["ram_builds"]["configured_bytes"].is_null());
    assert_eq!(doc["ram_builds"]["checkouts"], serde_json::json!([]));
    assert!(!s.home.path().join("fastgate").exists());
}

#[test]
fn doctor_reports_a_configured_budget_and_an_explicit_zero() {
    let s = Sample::new();
    let home = s.home.path().join("fastgate");
    for (setting, expected, mode) in [("2GiB", 2_u64 << 30, "configured"), ("0GiB", 0, "disk")] {
        fs::write(
            home.join("fastgate.toml"),
            format!(
                "{}[builds]\nram-budget = '{setting}'\n",
                crate::common::fixture::DISK_RESERVE
            ),
        )
        .expect("fixture global config");
        let (doc, out) = s.json(&["doctor"]);
        assert_eq!(code(&out), 0, "{doc}");
        let ram = &doc["ram_builds"];
        assert_eq!(ram["mode"], mode);
        assert_eq!(ram["configured_bytes"], expected);
        assert_eq!(ram["effective_bytes"], expected);
        assert_eq!(ram["budget_source"], "~/.fastgate/fastgate.yaml");
        crate::common::conforms(&s, &["doctor"], &doc);

        let text = stdout(&s.run(&["doctor"]));
        let amount = fastgate_base::format::bytes(expected);
        assert!(
            text.contains(&format!(
                "{amount} machine-wide budget from ~/.fastgate/fastgate.yaml"
            )),
            "{text}"
        );
    }
}
