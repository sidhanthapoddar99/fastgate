//! `[general] min-version` in both directions: the release a config was written for, against
//! this fastgate and the oldest config it reads.

use super::{Project, TARGET, migrate, stderr};
use crate::common::product_version;
use fastgate_workspace::config::OLDEST_CONFIG;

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
             configs from {OLDEST_CONFIG} on; run fastgate config migrate",
            product_version()
        )),
        "{err}"
    );
    let (doc, code, text) = migrate(&p, &[]);
    assert_eq!(code, Some(0), "{doc}");
    let raised = format!("min-version = \"{}\"", product_version());
    assert!(text.contains(&raised), "{text}");
    let out = p.run(&["check"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
}

#[test]
fn check_shows_what_the_config_was_written_for_and_what_this_fastgate_reads() {
    let this = product_version();
    let cases = [
        (
            format!("[general]\nmin-version = \"{OLDEST_CONFIG}\"\n"),
            Some(OLDEST_CONFIG),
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
