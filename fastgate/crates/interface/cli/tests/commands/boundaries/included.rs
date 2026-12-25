//! The warning about files that an `include` of `fastgate.toml` brings back.

use super::{add_files, selected, warning};
use crate::common::{Sample, code, commit};
use std::fs;

const CONFIG: &str = r#"
[boundary.client]
paths = ["apps/web/**", "apps/admin/**"]

[boundary.server]
paths = ["svc/**"]

[target.browser]
boundary = "client"
runner = "command"
command = ["true"]

[target.api]
boundary = "server"
runner = "command"
command = ["true"]
"#;

fn sample() -> Sample {
    let sample = Sample::new();
    let _ = fs::remove_dir_all(sample.dir.path().join(".fastgate"));
    sample.write("fastgate.toml", CONFIG);
    add_files(&sample);
    sample
}

#[test]
fn overlapping_folders_match_either_boundary_and_force_include_has_its_own_warning() {
    let sample = sample();
    sample.write("apps/web/docs/api.json", "a reference");
    let config = CONFIG.replace(
        "paths = [\"svc/**\"]",
        "paths = [\"svc/**\", \"apps/web/**\"]\ninclude = [\"apps/web/docs/api.json\"]",
    );
    sample.write("fastgate.toml", &config);
    commit(
        sample.dir.path(),
        "a tracked document included by a second boundary",
    );
    let args = ["run", "api", "--dir", "apps/web"];
    let doc = selected(&sample, &args, &["api"]);
    assert!(warning(&doc, "FG2049") && warning(&doc, "FG2050"), "{doc}");
    assert!(doc.to_string().contains("apps/web/docs/api.json"), "{doc}");
    assert!(!warning(&doc, "FG2045"), "{doc}");
    sample.write(
        "fastgate.toml",
        &format!("{config}\n[warnings]\ntracked-ignored=false\nforce-include=false\n"),
    );
    let doc = selected(&sample, &args, &["api"]);
    assert!(
        !warning(&doc, "FG2049") && !warning(&doc, "FG2050"),
        "{doc}"
    );
    assert!(warning(&doc, "FG2046"), "{doc}");
}

#[test]
fn a_literal_include_warns_even_before_the_file_is_added_to_git() {
    let sample = sample();
    sample.write("apps/web/README.md", "pending");
    sample.write(
        "fastgate.toml",
        &format!("include = ['apps/web/README.md']\n{CONFIG}"),
    );
    let (doc, out) = sample.json(&["plan"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert!(!warning(&doc, "FG2049") && warning(&doc, "FG2050"), "{doc}");
    assert!(
        doc.to_string().contains("client → apps/web/README.md"),
        "{doc}"
    );
}

#[test]
fn protected_ignored_examples_are_counted_even_when_force_included() {
    let sample = sample();
    let token = "private-doc-71";
    sample.write("apps/web/docs/private-doc-71.json", "fixture");
    let config = CONFIG.replace(
        "paths = [\"svc/**\"]",
        "paths = [\"svc/**\",\"apps/web/**\"]\ninclude = [\"apps/web/docs/*.json\"]",
    );
    sample.write("fastgate.toml", &config);
    commit(sample.dir.path(), "tracked document");
    let out = sample
        .kept_command()
        .env("GITHUB_TOKEN", token)
        .args(["run", "api", "--json"])
        .output()
        .unwrap();
    let (doc, exit) = crate::common::document(&out);
    assert_eq!(exit, 0);
    for code in ["FG2049", "FG2050"] {
        let d = doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["code"] == code)
            .expect("warning");
        assert!(!d.to_string().contains(token));
        assert!(d["cause"].as_str().unwrap().contains("protected"));
    }
}
