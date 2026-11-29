mod common;

use common::{Sample, code, stdout};

#[test]
fn doctor_shows_an_accounting_source_without_writing() {
    let s = Sample::new();
    let (doc, out) = s.json(&["doctor"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert!(matches!(
        doc["io"]["source"].as_str(),
        Some("io.stat" | "getrusage")
    ));
    assert_eq!(doc["io"]["applied"], false);
    assert_eq!(doc["ram_builds"]["mode"], "disk");
    assert!(doc["ram_builds"]["configured_bytes"].is_null());
    assert!(!s.home.path().join("fastgate").exists());
}
