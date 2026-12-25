//! `min-version` in both directions: the release a config was written for, against this fastgate and
//! the oldest config it reads.

use super::{Project, TARGET, stderr};
use crate::common::product_version;
use fastgate_workspace::config::{OLDEST_CONFIG, OLDEST_TOML};

fn project(general: &str) -> Project {
    let project = Project::new(&[("fastgate.toml", &format!("{general}{TARGET}"))]);
    project.git(&["add", "-A"]);
    project
}

#[test]
fn a_config_written_for_an_older_release_than_this_reads_stops_until_migrated() {
    let p = project("[general]\nmin-version = \"0.4.1\"\n");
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
    let cases = [
        (
            format!("[general]\nmin-version = \"{OLDEST_TOML}\"\n"),
            Some(OLDEST_TOML),
        ),
        (String::new(), None),
    ];
    for (general, written) in cases {
        let p = project(&general);
        let out = p.run(&["check"], &[]);
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        let text = String::from_utf8_lossy(&out.stdout);
        let written_for = written.map_or("no min-version".to_owned(), |v| format!("fastgate {v}"));
        let line = format!(
            "config written for {written_for}; this is fastgate {this}, which reads configs from \
             {OLDEST_TOML} on"
        );
        assert!(text.contains(&line), "{text}");
        let (doc, _) = p.json(&["check", "--json"], &[]);
        let versions = &doc["versions"];
        assert_eq!(versions["written_for"], serde_json::json!(written), "{doc}");
        assert_eq!(versions["running"], this.as_str(), "{doc}");
        assert_eq!(versions["reads_from"], OLDEST_TOML, "{doc}");
    }
}

#[test]
fn a_file_of_the_new_form_is_never_too_old() {
    for written in [OLDEST_CONFIG, "0.8.0"] {
        let main = format!("min-version: {written}\n");
        let boundary = "paths: [api/**]\ncustom:\n  words: { type: test, run: [\"true\"] }\n";
        let p = Project::new(&[
            (".fastgate/fastgate.yaml", &main),
            (".fastgate/boundaries/api.yaml", boundary),
            ("api/code", "1"),
        ]);
        p.git(&["add", "-A"]);
        let (doc, out) = p.json(&["check", "--json"], &[]);
        assert_eq!(out.status.code(), Some(0), "{doc}");
        assert_eq!(doc["versions"]["written_for"], written, "{doc}");
        assert_eq!(doc["versions"]["reads_from"], OLDEST_CONFIG, "{doc}");
    }
}
