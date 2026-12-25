//! `min-version` in both directions: the release a config was written for, against this fastgate and
//! the oldest config it reads.

use super::{Project, TARGET, stderr};
use crate::common::product_version;
use fastgate_workspace::config::{OLDEST_CONFIG, OLDEST_TOML};

#[test]
fn a_config_written_for_an_older_release_than_this_reads_stops_until_migrated() {
    let config = format!("[general]\nmin-version = \"0.4.1\"\n{TARGET}");
    let p = Project::new(&[("fastgate.toml", &config)]);
    let out = p.run(&["check"], &[]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(
        err.contains(&format!(
            "error[FG2060]: this config was written for fastgate 0.4.1; fastgate {} reads \
             configs from {OLDEST_TOML} on; run fastgate config migrate",
            product_version()
        )),
        "{err}"
    );
}

#[test]
fn check_shows_what_the_config_was_written_for_and_what_this_fastgate_reads() {
    let this = product_version();
    let boundary = "paths: [api/**]\ncustom:\n  words: { type: test, run: [\"true\"] }\n";
    for written in [Some(OLDEST_CONFIG), Some("0.8.0"), None] {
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
        let line = format!(
            "config written for {written_for}; this is fastgate {this}, which reads configs from \
             {OLDEST_CONFIG} on"
        );
        assert!(text.contains(&line), "{text}");
        let (doc, _) = p.json(&["check", "--json"], &[]);
        let versions = &doc["versions"];
        assert_eq!(versions["written_for"], serde_json::json!(written), "{doc}");
        assert_eq!(versions["running"], this.as_str(), "{doc}");
        assert_eq!(versions["reads_from"], OLDEST_CONFIG, "{doc}");
    }
}
