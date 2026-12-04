//! Dependency graph compilation through the ordinary project config loader.

use fastgate_diag::Diagnostic;
use fastgate_workspace::config::{Find, JobId, LoadOptions, Loaded};

fn load(source: &str) -> Result<Loaded, Vec<Diagnostic>> {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("fastgate.toml"), source).unwrap();
    fastgate_workspace::config::load(&LoadOptions::files_only(Find::Upward(root.path().into())))
}

#[test]
fn the_graph_gives_parts_both_sets_of_prepare_dependencies() {
    let config = load(
        r#"
[step.shared]
command = ['true']
[step.local]
command = ['true']
[target.parent]
runner = 'parts'
parts = ['first', 'second']
needs = ['shared']
[target.first]
runner = 'command'
selection = 'opt-in'
command = ['true']
needs = ['shared', 'local']
[target.second]
runner = 'command'
selection = 'opt-in'
command = ['true']
[target.peer]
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
    let shared = JobId::Step("shared".into());
    assert_eq!(
        first.needs,
        [shared.clone(), JobId::Step("local".into())].into()
    );
    assert_eq!(second.needs, [shared.clone()].into());
    assert_eq!(
        config.graph.leaves("peer").unwrap()[0].needs,
        [shared].into()
    );
}

#[test]
fn unknown_preparation_and_cyclic_parts_keep_their_config_locations() {
    let diags = load(
        r#"
[target.a]
runner = 'parts'
parts = ['b']
needs = ['missing']
[target.b]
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
