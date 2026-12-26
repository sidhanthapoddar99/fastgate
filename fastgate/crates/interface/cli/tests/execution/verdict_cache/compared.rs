//! Reuse must respect build features and the search order of headers.

use super::rust::run_targets;
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{Sample, assert_reused, commit, target};

/// A Rust boundary `name` over `paths`, with one group of tests, `unit`.
fn boundary(name: &str, paths: &str) -> (String, String) {
    let text = format!(
        "language: rust\npaths: [{paths}]\nlint: false\nformat: false\ntypecheck: false\n\
         case-limit: 30s\ntest: {{ unit: {{}} }}\n"
    );
    (format!("boundaries/{name}.yaml"), text)
}

fn sample_of(boundaries: &[(String, String)]) -> Sample {
    let files = boundaries.iter();
    let files = files.map(|(file, text)| (file.as_str(), text.as_str()));
    let sample = Sample::with_config(&files.collect::<Vec<_>>());
    sample.write(".gitignore", "target\n");
    sample
}

/// The checks of `alpha` and `beta`.
pub(super) const BOTH: [&str; 2] = ["alpha.unit", "beta.unit"];

/// A project whose test of `alpha` passes only with a feature that its group has.
pub(super) fn group_project() -> Sample {
    let dep = ("boundaries/dep.yaml".into(), "paths: [dep/**]\n".into());
    let uses = |name: &str| {
        let (file, text) = boundary(name, &format!("{name}/**"));
        (file, format!("{text}uses: [dep]\n"))
    };
    let project = sample_of(&[uses("alpha"), uses("beta"), dep]);
    let root = project.dir.path();
    let extra = "pub fn extra() -> bool { cfg!(feature = \"extra\") }\n";
    let test = |name: &str| format!("#[test]\nfn {name}() {{ assert!(dep::extra()); }}\n");
    let crates = [
        ("dep", "[features]\nextra = []\n", extra),
        (
            "alpha",
            "[dependencies]\ndep = { path = '../dep' }\n",
            &test("alpha"),
        ),
        (
            "beta",
            "[dependencies]\ndep = { path = '../dep', features = ['extra'] }\n",
            &test("beta"),
        ),
    ];
    write_workspace(root, &crates);
    generate_lockfile(root);
    commit(root, "a feature that only the group has");

    project
}

/// Runs `alpha` with its group in a [`group_project`].
#[track_caller]
pub(super) fn group_ran(project: &Sample) {
    let (exit, group) = run_targets(project, &[], &BOTH, &[]);
    assert_eq!(exit, 0, "{group}");
    assert_eq!(target(&group, BOTH[0])["rust_build"], "group", "{group}");
}

/// The build takes the first header that it finds. The one that it did not find before is on no
/// list of what it read, and neither is the test that comes with it.
#[test]
fn a_header_that_comes_earlier_in_the_search_and_its_new_test_are_seen() {
    let project = sample_of(&[boundary("app", "'**'")]);
    let root = project.dir.path();
    project.write(
        "Cargo.toml",
        "[package]\nname = 'app'\nversion = '0.1.0'\nedition = '2024'\nbuild = 'build.rs'\n",
    );
    project.write("src/lib.rs", "#[test]\nfn old() {}\n");
    project.write(
        "tests/extra.rs",
        "#[cfg(extra)]\n#[test]\nfn new() { panic!(\"only with the first header\"); }\n",
    );
    project.write(
        "build.rs",
        "fn main() {
    println!(\"cargo::rustc-check-cfg=cfg(extra)\");
    let mut found = [\"first/flags.h\", \"second/flags.h\"].iter();
    let header = found.find_map(|path| std::fs::read_to_string(path).ok());
    if header.expect(\"a header\").contains(\"EXTRA\") {
        println!(\"cargo::rustc-cfg=extra\");
    }
}
",
    );
    project.write("second/flags.h", "// none\n");
    generate_lockfile(root);
    commit(root, "a build that searches for its header");
    let app = "app.unit";
    let (exit, first) = run_targets(&project, &[], &[app], &[]);
    assert_eq!(exit, 0, "{first}");
    let (_, again) = run_targets(&project, &[], &[app], &[]);
    assert_reused(&again, &[app]);

    project.write("first/flags.h", "#define EXTRA\n");
    let (exit, new) = run_targets(&project, &[], &[app], &[]);
    assert_eq!(exit, 1, "{new}");
    let failed = new["failures"][0].to_string();
    assert!(failed.contains("new"), "{new}");
}
