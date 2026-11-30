//! Dependency graph compilation through the ordinary project config loader.

use fast_gate_config::{Find, JobId, LoadOptions, Loaded};
use fast_gate_diag::Diagnostic;

fn load(source: &str) -> Result<Loaded, Vec<Diagnostic>> {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("fast-gate.toml"), source).unwrap();
    fast_gate_config::load(&LoadOptions::files_only(Find::Upward(root.path().into())))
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

#[test]
fn a_prepare_output_names_a_relative_directory_and_a_positive_cold_bound() {
    let config = r#"
[step.prepare]
command = ['true']
[target.bundle]
runner = 'parts'
parts = ['part']
needs = ['prepare']
prepare-output = { root = 'studio', bytes = 4194304, producer-private = ['logs/build'], producer-private-files = ['logs/build.lock'] }
[target.part]
runner = 'command'
reader-build-cache = ['build/target']
selection = 'opt-in'
command = ['true']
"#;
    let loaded = load(config).unwrap();
    let output = loaded.config.runs["bundle"]
        .prepare_output
        .as_ref()
        .unwrap();
    assert_eq!(output.root, std::path::Path::new("studio"));
    assert_eq!(output.bytes.get(), 4194304);
    assert_eq!(
        output.producer_private,
        [std::path::PathBuf::from("logs/build")]
    );
    assert_eq!(
        output.producer_private_files,
        [std::path::PathBuf::from("logs/build.lock")]
    );
    assert_eq!(
        loaded.config.runs["part"].reader_build_cache,
        [std::path::PathBuf::from("build/target")]
    );
    assert!(load(&config.replace("logs/build", "logs/../outside")).is_err());
    assert!(load(&config.replace("build/target", "/outside")).is_err());
    for bad in ["/studio", "../studio"] {
        let faults =
            load(&config.replace("root = 'studio'", &format!("root = '{bad}'"))).unwrap_err();
        assert!(
            faults
                .iter()
                .any(|fault| fault.cause.contains("relative directory")),
            "{faults:?}"
        );
    }
    assert!(load(&config.replace("bytes = 4194304", "bytes = 0")).is_err());
}
