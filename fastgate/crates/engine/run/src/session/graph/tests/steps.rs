//! The jobs behind a `[step]`, which only the old config has.

use super::*;

const PROJECT: &str = r#"
[boundary.suite]
paths = ['**']
[step.prepare]
command = ['true']
[step.local]
command = ['true']
[target.assemble]
boundary = 'suite'
runner = 'parts'
parts = ['first', 'second']
needs = ['prepare']
[target.first]
boundary = 'suite'
runner = 'command'
selection = 'opt-in'
command = ['true']
needs = ['local']
[target.second]
boundary = 'suite'
runner = 'command'
selection = 'opt-in'
command = ['true']
[target.consumer]
boundary = 'suite'
runner = 'command'
command = ['true']
needs = ['prepare']
"#;

fn stepped() -> (Config, [String; 2]) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("fastgate.toml");
    fastgate_workspace::config::migrate::write_test_project(file, PROJECT).unwrap();
    let options = LoadOptions::files_only(Find::Upward(dir.path().into()));
    let loaded = fastgate_workspace::config::load(&options).expect("the fixture config is valid");
    (loaded.config, ["assemble", "consumer"].map(str::to_owned))
}

#[test]
fn an_exact_part_filter_never_selects_the_other_parts_private_step() {
    let filter = Filter::Case(CaseId("second::example".into()));
    let (config, chosen) = stepped();
    assert_eq!(steps(&config.graph, &chosen, Some(&filter)), ["prepare"]);
    assert_eq!(steps(&config.graph, &chosen, None), ["local", "prepare"]);
}

#[test]
fn shared_preparation_excludes_reused_jobs_and_preserves_step_order() {
    let (config, targets) = stepped();
    let mut graph = Graph::<u32>::select(&config.graph, &targets, None, true).unwrap();
    let common = |g: &Graph<u32>| g.common_recipe(&config.graph, &targets, None);
    assert!(
        common(&graph).is_none(),
        "the first part also needs a local step"
    );
    let first = JobId::Part {
        parent: "assemble".into(),
        name: "first".into(),
    };
    graph.reuse(&first).unwrap();
    assert_eq!(common(&graph).unwrap(), &["prepare"]);
    graph.reuse(&JobId::Target("consumer".into())).unwrap();
    assert!(
        common(&graph).is_none(),
        "a lone worker prepares after checking its pass"
    );
}
