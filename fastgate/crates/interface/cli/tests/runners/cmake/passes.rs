//! What a test finds through its variables, and what a kept pass rests on.

use super::project::{CONFIG, Project, passes};
use crate::common::assert_reused;
use std::fs;

#[test]
fn a_test_finds_its_data_through_the_checkouts_path() {
    let Some(project) = Project::cxx() else {
        return;
    };
    let test = r#"#include <cstdio>
#include <cstdlib>
int main() {
    const char *zones = std::getenv("ZONES");
    return zones && zones[0] == '/' && std::fopen(zones, "r") ? 0 : 1;
}
"#;
    project.write("limit_test.cpp", test);
    project.write("zones/utc", "0");
    let env = |value: &str| format!("{CONFIG}env = {{ ZONES = '{value}/zones/utc' }}\n");
    project.write("fastgate.toml", &env("{root}"));
    passes(&project.run(&["c"]));
    project.write("fastgate.toml", &env("{other}"));
    assert_eq!(project.run(&["c"]).1, 1);
}

/// The header stands outside the checkout, as a system's does, so no look at the checkout sees it
/// change.
#[test]
fn a_pass_rests_on_each_header_that_a_compiler_read() {
    let Some(project) = Project::cxx() else {
        return;
    };
    let system = tempfile::tempdir().expect("a folder of headers");
    let header = system.path().join("system.h");
    fs::write(&header, "#define SYSTEM 10\n").expect("a header");
    let test = "#include <system.h>\nint main() { return SYSTEM == 10 ? 0 : 1; }\n";
    project.write("limit_test.cpp", test);
    project.write(
        "fastgate.toml",
        &format!("{CONFIG}cache-inputs = 'declared'\n"),
    );
    let flags = format!("-isystem {}", system.path().display());
    let run = || project.run_env(&["--cache", "c"], &[("CXXFLAGS", &flags)]);
    let first = run();
    passes(&first);
    let why = &first.0["targets"][0]["cache"]["why"];
    let stored = why.as_str().is_some_and(|why| why.contains("was stored"));
    assert!(stored, "{:#}", first.0);
    assert_reused(&run().0, &["c"]);
    fs::write(&header, "#define SYSTEM 11\n").expect("another header");
    let (doc, exit) = run();
    assert_eq!(exit, 1, "{doc:#}");
    fs::write(&header, "#define SYSTEM 10\n").expect("the first header");
    assert_reused(&run().0, &["c"]);
}
