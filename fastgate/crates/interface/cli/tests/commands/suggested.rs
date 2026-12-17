//! The config line that the live view's Improve page may ask for. It must load as it stands
//! there, because a person copies it from the screen.

use crate::common;
use serde_json::Value;

#[test]
fn the_suggested_line_loads_and_sets_its_key() {
    // A plain name, and one with every kind of sign that a name may have.
    for target in ["unit", "2nd_slow-Tests"] {
        let (dir, home) = (
            tempfile::tempdir().expect("temp"),
            tempfile::tempdir().expect("temp"),
        );
        let text = fastgate_tui::suggested_config(target)
            + "runner = \"rust\"\nboundary = 'fixture'\n[boundary.fixture]\npaths = ['**']\n";
        crate::common::write_test_project(dir.path().join("fastgate.toml"), &text).expect("write");
        let show = ["config", "show", "--json"];
        let out = common::fastgate(dir.path(), home.path(), &show, &[]);
        let said = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(0), "{text}{said}");
        assert!(!said.contains("warning"), "{text}{said}");
        let doc: Value = serde_json::from_slice(&out.stdout).expect("JSON");
        let key = format!("target.{target}.cache-inputs");
        let rows = doc["values"].as_array().expect("values");
        let row = rows.iter().find(|row| row["key"] == key.as_str());
        let row = row.unwrap_or_else(|| panic!("no {key} in {rows:?}"));
        assert_eq!(
            row["source"]["file"], ".fastgate/boundaries/fixture.toml",
            "{row}"
        );
        assert_eq!(row["source"]["line"], 4, "{row}");
        assert_eq!(row["value"], "declared", "{row}");
    }
}
