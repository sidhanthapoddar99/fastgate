//! A check with `when: asked` runs only when somebody asks for it. The gate starts none, and says
//! which ones the change reaches.

use super::Project;
use serde_json::{Value, json};

/// The checks that the report says were left out, and those that ran.
fn left_and_ran(report: &Value) -> (Value, Vec<&str>) {
    let rungs = report["rungs"].as_array().into_iter().flatten();
    let parts = rungs.flat_map(|rung| [&rung["details"], &rung["details"]["commands"]]);
    let targets = parts.flat_map(|at| at["targets"].as_array().into_iter().flatten());
    let ran = targets.filter_map(|target| target["name"].as_str());
    (report["only_when_asked"]["targets"].clone(), ran.collect())
}

#[test]
fn a_gate_names_the_checks_that_run_only_when_asked() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: [api/**]\ncustom:\n  \
             unit: { type: test, run: ['true'], reads: [] }\n  \
             slow: { type: test, run: ['false'], reads: [], when: asked }\n  \
             scan: { type: check, run: ['false'], reads: [], when: asked }\n",
        ),
        (
            ".fastgate/boundaries/web.yaml",
            "paths: [web/**]\ncustom:\n  \
             unit: { type: test, run: ['true'], reads: [] }\n  \
             slow: { type: test, run: ['false'], reads: [conf/slow.txt], when: asked }\n",
        ),
        ("api/code", "1"),
        ("web/code", "1"),
        ("conf/slow.txt", "1"),
    ]);
    let all = json!(["api.scan", "api.slow", "web.slow"]);
    let api = json!(["api.scan", "api.slow"]);
    let web = json!(["web.slow"]);
    for (edit, words, left, ran) in [
        ("api/code", &["gate"][..], &api, &["api.unit"][..]),
        ("web/code", &["gate"], &web, &["web.unit"]),
        ("conf/slow.txt", &["gate"], &web, &[]),
        (
            ".fastgate/boundaries/web.yaml",
            &["gate"],
            &web,
            &["web.unit"],
        ),
        ("README.md", &["gate"], &Value::Null, &[]),
        (
            "api/code",
            &["gate", "--all"],
            &all,
            &["api.unit", "web.unit"],
        ),
        (
            "api/code",
            &["gate", "--test-target", "web.unit"],
            &Value::Null,
            &["web.unit"],
        ),
    ] {
        let path = project.root().join(edit);
        let before = std::fs::read_to_string(&path).ok();
        project.write(
            edit,
            &format!("{}\n", before.as_deref().unwrap_or_default()),
        );
        let (report, exit) = project.ask(words);
        assert_eq!(exit, 0, "{edit}, {words:?}: {report:#}");
        let told = left_and_ran(&report);
        assert_eq!(
            told,
            (left.clone(), ran.to_vec()),
            "{edit}, {words:?}: {report:#}"
        );
        match before {
            Some(before) => std::fs::write(path, before).expect("written"),
            None => std::fs::remove_file(path).expect("removed"),
        }
    }
    project.write("web/code", "2");
    let out = project.sample.kept_command().arg("gate").output();
    let text = String::from_utf8(out.expect("the binary runs").stdout).expect("text");
    let line = "\nnot run: web.slow (when: asked). fastgate run web.slow\n";
    assert!(text.contains(line), "{text}");
}
