//! The selected tests must see the features of the declared Cargo call even in a cold folder.

use super::*;
use crate::common::fixture;

mod docs;

const ALL: [&str; 4] = ["alpha", "beta", "client", "shared"];

/// Only beta enables a feature on shared. Alpha observes it and client depends on alpha.
fn project() -> Project {
    let app = format!("{APP}    features: [beta/mode]\n");
    let files = [("fastgate.yaml", SETTINGS), ("boundaries/app.yaml", &app)];
    let project = Project::of(&files, &ALL);
    let uses = "[dependencies]\nshared = { path = '../shared' }\n";
    for (name, extra) in [
        ("alpha", uses.to_owned()),
        ("client", format!("{uses}alpha = {{ path = '../alpha' }}\n")),
        (
            "beta",
            format!("{uses}[features]\nmode = ['shared/extra']\n"),
        ),
        ("shared", "[features]\nextra = []\n".into()),
    ] {
        let path = project.root().join(name).join("Cargo.toml");
        let manifest = fs::read_to_string(&path).unwrap();
        fs::write(path, manifest + &extra).unwrap();
    }
    let path = project.root().join("shared/src/lib.rs");
    let shared = fs::read_to_string(&path).unwrap();
    fs::write(
        path,
        shared + "pub fn extra() -> bool { cfg!(feature = \"extra\") }\n",
    )
    .unwrap();
    generate_lockfile(project.root());
    commit(project.root(), "only the other package enables the feature");
    project
}

fn alpha(project: &Project, expected: bool) {
    project.edit("alpha", "changed");
    let path = project.root().join("alpha/src/lib.rs");
    let test = fs::read_to_string(&path).unwrap();
    let check = format!("fn alpha() {{ assert_eq!(shared::extra(), {expected});");
    fs::write(path, test.replace("fn alpha() {", &check)).unwrap();
}

#[test]
fn a_leaf_edit_keeps_the_features_of_the_whole_call_and_tests_its_consumers() {
    let project = project();
    alpha(&project, true);
    project.run(&CHANGED, &["alpha", "client"]);
    project.run(&CHANGED, &[]);
    project.run(&WHOLE, &ALL);
    // A smaller build would leave the feature off and wrongly pass this test.
    alpha(&project, false);
    let mut cmd = project.fastgate(project.root());
    let out = cmd
        .args(["run", "--only", "tests", "--json"])
        .args(CHANGED)
        .output()
        .unwrap();
    let (doc, exit) = document(&out);
    assert_eq!(exit, 1, "{doc}");
    assert!(
        doc["failures"][0]["case"]
            .as_str()
            .unwrap()
            .contains("alpha")
    );
}

#[test]
fn a_shared_edit_a_manifest_or_no_resolved_graph_runs_every_package_with_features() {
    let project = project();
    alpha(&project, true);
    let tools = tempfile::tempdir().unwrap();
    let path = fixture::cargo_shim(
        tools.path(),
        "case \" $* \" in *' --all-features '*) exit 1;; esac",
    );
    let mut cmd = project.fastgate(project.root());
    let out = cmd
        .env("PATH", path)
        .args(["run", "--only", "tests", "--json"])
        .args(CHANGED)
        .output()
        .unwrap();
    let (doc, exit) = document(&out);
    assert_eq!(exit, 0, "{doc}");
    let warnings = doc["diagnostics"].as_array().unwrap();
    assert_eq!(
        warnings.iter().filter(|d| d["code"] == "FG4028").count(),
        1,
        "{warnings:?}"
    );
    assert_eq!(project.ran(), ALL);
    let shared = project.root().join("shared/src/lib.rs");
    let source = fs::read_to_string(&shared).unwrap();
    fs::write(&shared, source.clone() + "// shared edit\n").unwrap();
    project.run(&CHANGED, &ALL);
    fs::write(shared, source).unwrap();
    let manifest = project.root().join("alpha/Cargo.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(manifest, text + "# manifest edit\n").unwrap();
    project.run(&CHANGED, &ALL);
    alpha(&project, true);
    commit(project.root(), "restore a source-only edit next");
    project.edit("beta", "edited");
    project.run(&CHANGED, &["beta"]);
}
