//! What only `fastgate.toml` has: includes, `config-dir` in the local file, and keys whose name changed
//! or that do nothing any more.

use super::{Project, TARGET, stderr};
use crate::common::{self, write};

#[test]
fn the_local_file_loads_an_absolute_machine_path_and_home_prefixed_includes() {
    let p = Project::new(&[(
        "fastgate.toml",
        &format!("[project]\ninclude = [\"~/part.toml\"]\n{TARGET}"),
    )]);
    write(p.home.path(), "part.toml", "[defaults]\nbudget = \"8s\"\n");
    let settings = p.home.path().join("machine");
    std::fs::create_dir(&settings).expect("machine folder");
    write(&settings, "fastgate.toml", "[defaults]\nbudget = \"15s\"\n");
    let config = format!("config-dir = {:?}\n", settings.to_str().unwrap());
    write(p.dir.path(), "fastgate.local.toml", &config);
    let (doc, out) = p.json(&["config", "show", "--json"], &[]);
    assert_eq!(common::code(&out), 0, "{doc:#}");
    let values = doc["values"].as_array().expect("effective values");
    let budget = values
        .iter()
        .find(|row| row["key"] == "test.budget")
        .expect("budget");
    assert_eq!(budget["value"], "8s");
    assert!(
        budget["source"]["file"]
            .as_str()
            .unwrap()
            .ends_with("/part.toml")
    );
}

#[test]
fn global_deprecation_warning_appears_once_in_a_run() {
    let project = Project::new(&[("fastgate.toml", TARGET)]);
    let fg_home = project.home.path().join(".fastgate");
    std::fs::create_dir_all(&fg_home).expect("mkdir .fastgate");
    write(&fg_home, "fastgate.toml", "[defaults]\nbudget = \"10s\"\n");
    let env = [("FASTGATE_GUARD", "off")];
    let (doc, out) = project.json(&["run", "--json", "t"], &env);
    assert_eq!(out.status.code(), Some(0), "{doc}");
    let count = doc["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter(|d| d["code"] == "FG2033")
        .count();
    assert_eq!(count, 1, "{doc}");

    let checked = project.run(&["check"], &env);
    assert_eq!(checked.status.code(), Some(0), "{}", stderr(&checked));
    assert_eq!(
        stderr(&checked).matches("warning[FG2033]").count(),
        1,
        "{}",
        stderr(&checked)
    );
}

#[test]
fn check_names_the_keys_that_do_nothing() {
    let config = format!("[cache]\ndefault-excludes = false\n{TARGET}git-ignore = false\n");
    let p = Project::new(&[("fastgate.toml", &config)]);
    let (doc, out) = p.json(&["check", "--json"], &[]);
    assert_eq!(out.status.code(), Some(0), "{doc}");
    let notes = doc["diagnostics"].as_array().unwrap().iter();
    let without_effect = notes.filter(|note| note["code"] == "FG2032");
    let causes: Vec<_> = without_effect.map(|note| &note["cause"]).collect();
    let keys = ["cache.default-excludes", "target.t.git-ignore"];
    let keys = keys.map(|key| format!("`{key}` does nothing any more"));
    assert_eq!(causes, keys.each_ref(), "{doc}");
}

#[test]
fn check_reports_an_include_that_matches_nothing_and_still_passes() {
    let config = format!("[project]\ninclude = [\"parts/*.toml\"]\n{TARGET}");
    let p = Project::new(&[("fastgate.toml", &config)]);
    let out = p.run(&["check"], &[]);
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(stderr(&out).contains("warning[FG2021]"), "{}", stderr(&out));
}
