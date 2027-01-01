//! `min-version` in both directions: the release a config was written for, against this fastgate and
//! the oldest config it reads.

use super::{Project, stderr};
use crate::common::product_version;
use fastgate_workspace::config::OLDEST_CONFIG;

#[test]
fn a_checkout_without_the_project_file_stops_before_any_check() {
    for extension in ["toml", "yaml", "json"] {
        let file = format!("fastgate.{extension}");
        let p = Project::new(&[(&file, "")]);
        let out = p.run(&["run"], &[]);
        let err = stderr(&out);
        assert_eq!(out.status.code(), Some(2), "{file}: {err}");
        assert!(err.contains("error[FG2043]"), "{file}: {err}");
        assert!(err.contains(super::MAIN), "{file}: {err}");
        assert!(err.contains("fastgate init"), "{file}: {err}");
    }
}

#[test]
fn check_shows_what_the_config_was_written_for_and_what_this_fastgate_reads() {
    let this = product_version();
    let boundary = "paths: [api/**]\ncustom:\n  words: { type: test, run: [\"true\"] }\n";
    for written in [Some(this.as_str()), Some("0.8.0"), None] {
        let main = written.map_or(String::new(), |v| format!("min-version: {v}\n"));
        let p = Project::new(&[
            (".fastgate/fastgate.yaml", &main),
            (".fastgate/boundaries/api.yaml", boundary),
            ("api/code", "1"),
        ]);
        let out = p.run(&["check"], &[]);
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        let text = String::from_utf8_lossy(&out.stdout);
        let written_for = written.map_or("no min-version".to_owned(), |v| format!("fastgate {v}"));
        // One that is written for the oldest config needs no word of it.
        let reads = match written == Some(OLDEST_CONFIG) {
            true => String::new(),
            false => format!(", which reads configs from {OLDEST_CONFIG} on"),
        };
        let line = format!("config written for {written_for}; this is fastgate {this}{reads}\n");
        assert!(text.contains(&line), "{text}");
        let (doc, _) = p.json(&["check", "--json"], &[]);
        let versions = &doc["versions"];
        assert_eq!(versions["written_for"], serde_json::json!(written), "{doc}");
        assert_eq!(versions["running"], this.as_str(), "{doc}");
        assert_eq!(versions["reads_from"], OLDEST_CONFIG, "{doc}");
    }
}
