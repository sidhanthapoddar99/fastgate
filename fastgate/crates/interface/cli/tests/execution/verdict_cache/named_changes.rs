//! A reason names only a difference in the inputs of the check that ran.

use super::*;
use crate::common::conforms;

#[test]
fn a_touch_and_an_unrelated_edit_do_not_take_the_place_of_the_changed_file() {
    let f = Fixture::new();
    f.write("ambient", "same");
    f.write("a.txt", "one");
    f.commit_inputs();
    f.prime();
    f.write("ambient", "same");
    f.write("a.txt", "two");
    f.write("shared.in", "dependency two");
    let run = f.run("one");
    conforms(&f.sample, &["run"], &run);
    let cache = &run["targets"][0]["cache"];
    assert_eq!(
        cache["changed_files"],
        serde_json::json!({"first":"shared.in","count":1}),
        "{cache}"
    );
    assert!(cache["why"].as_str().unwrap().contains("files: shared.in"));
    let text = f.invoke(&["why", CHECK], "one");
    assert!(
        stdout(&text).contains("files: shared.in"),
        "{}",
        stdout(&text)
    );
    let why = f.invoke(&["why", CHECK, "--json"], "one");
    let why: Value = serde_json::from_slice(&why.stdout).unwrap();
    assert_eq!(
        why["explanation"]["cache"]["changed_files"],
        cache["changed_files"]
    );
}

#[test]
fn several_changes_have_one_sorted_name_and_a_count() {
    let f = Fixture::new();
    f.write("ambient", "one");
    f.write("suite.sh", "one");
    f.commit_inputs();
    f.prime();
    for name in ["ambient", "suite.sh", "shared.in"] {
        f.write(name, "two");
    }
    let run = f.run("one");
    let cache = &run["targets"][0]["cache"];
    assert_eq!(cache["changed_files"]["count"], 3, "{cache}");
    assert!(
        cache["why"]
            .as_str()
            .unwrap()
            .contains("files: ambient and 2 more")
    );
}

#[test]
fn the_plain_run_line_names_the_file() {
    let f = Fixture::new();
    f.commit_inputs();
    f.prime();
    f.write("shared.in", "dependency two");
    let out = f.invoke(&["run", "--cache", CHECK], "one");
    let text = format!("{}{}", stdout(&out), String::from_utf8_lossy(&out.stderr));
    assert!(
        out.status.success() && text.contains("files: shared.in"),
        "{text}"
    );
}

#[test]
fn a_protected_change_keeps_only_the_group() {
    use super::whole::{CHECK, CUSTOM, Project};
    let project = Project::custom(CUSTOM);
    let token = "temporary-private-name-329";
    let file = format!("src/{token}.txt");
    project.write(&file, "one");
    crate::common::commit(project.root(), "protected input");
    let run = || {
        let out = project
            .sample
            .kept_command()
            .args(["run", "--cache", CHECK, "--json"])
            .env("GITHUB_TOKEN", token)
            .output()
            .unwrap();
        assert_eq!(code(&out), 0, "{}", stdout(&out));
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        crate::common::target(&report, CHECK)["cache"].clone()
    };
    run();
    project.write(&file, "two");
    let note = run();
    assert_eq!(note["changed"], serde_json::json!(["files"]), "{note}");
    assert!(note.get("changed_files").is_none() && !note.to_string().contains(token));
}
