//! Run graph compilation through the ordinary project config loader.

use fastgate_diag::Diagnostic;
use fastgate_workspace::config::{Find, JobId, LoadOptions, Loaded};

fn load(source: &str) -> Result<Loaded, Vec<Diagnostic>> {
    let root = tempfile::tempdir().unwrap();
    fastgate_workspace::config::migrate::write_test_project(
        root.path().join("fastgate.toml"),
        source,
    )
    .unwrap();
    fastgate_workspace::config::load(&LoadOptions::files_only(Find::Upward(root.path().into())))
}

#[test]
fn the_graph_gives_parts_both_sets_of_prepare_steps_once() {
    let config = load(
        r#"
[step.shared]
command = ['true']
[step.local]
command = ['true']
[boundary.lane]
paths=['**']
[target.parent]
boundary = 'lane'
runner = 'parts'
parts = ['first', 'second']
needs = ['shared']
[target.first]
boundary = 'lane'
runner = 'command'
selection = 'opt-in'
command = ['true']
needs = ['shared', 'local']
[target.second]
boundary = 'lane'
runner = 'command'
selection = 'opt-in'
command = ['true']
[target.peer]
boundary = 'lane'
runner = 'command'
command = ['true']
needs = ['shared']
"#,
    )
    .expect("valid graph")
    .config;
    let [first, second] = config.graph.leaves("parent").expect("parts") else {
        panic!("the parent has exactly two jobs");
    };
    assert_eq!(
        first.id,
        JobId::Part {
            parent: "parent".into(),
            name: "first".into()
        }
    );
    assert_eq!(first.prepares, ["shared", "local"]);
    assert_eq!(second.prepares, ["shared"]);
    assert_eq!(config.graph.leaves("peer").unwrap()[0].prepares, ["shared"]);
}

#[test]
fn unknown_preparation_and_cyclic_parts_keep_their_config_locations() {
    let diags = load(
        r#"
[boundary.lane]
paths=['**']
[target.a]
boundary = 'lane'
runner = 'parts'
parts = ['b']
needs = ['missing']
[target.b]
boundary = 'lane'
runner = 'parts'
parts = ['a']
"#,
    )
    .expect_err("invalid graph");
    for (key, name) in [
        ("target.a.parts[0]", "part `b`"),
        ("target.b.parts[0]", "part `a`"),
        ("target.a.needs[0]", "`missing`"),
    ] {
        assert!(
            diags.iter().any(|d| {
                d.location.as_ref().and_then(|loc| loc.key.as_deref()) == Some(key)
                    && d.cause.contains(name)
            }),
            "{diags:?}"
        );
    }
}
