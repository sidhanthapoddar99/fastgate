//! git's local variables, which a hook, `git bisect run` or `git rebase --exec` sets for the
//! caller's repository, never reach a test or a recipe. A check's own `env` may still set one.

use super::fixture;
use crate::common::{LIGHT_JOBS, code};

/// Fails, naming each one, when any of git's local variables but `GIT_PREFIX` reached the process.
const NONE_BUT_PREFIX: &str = r#"
        seen=$(env | grep -E '^GIT_(DIR|WORK_TREE|INDEX_FILE|COMMON_DIR|OBJECT_DIRECTORY|CONFIG_PARAMETERS|CONFIG_COUNT)=' || true)
        test -z "$seen" || {{ echo "inherited: $seen"; exit 1; }}"#;

#[test]
fn a_check_and_its_recipe_never_see_the_callers_git_variables() {
    // The scripts are texts of YAML, whose lines stand below the key that holds them.
    let recipe = format!(
        r#"reads: [input.txt]
run:
      - /bin/sh
      - -c
      - |{NONE_BUT_PREFIX}
        test -z "${{{{GIT_PREFIX+x}}}}" || exit 1
"#
    );
    let lane = format!(
        r#"paths: [input.txt]
custom:
  t:
    type: test
    reads: []
    recipes: [verify]
    env: {{ GIT_PREFIX: own }}
    run:
      - /bin/sh
      - -c
      - |{NONE_BUT_PREFIX}
        test "$GIT_PREFIX" = own || exit 1
"#
    );
    let sample = fixture(&[
        ("recipes/verify.yaml", &recipe),
        ("boundaries/lane.yaml", &lane),
    ]);
    let git_dir = sample.dir.path().join(".git");
    let index = git_dir.join("index");
    let (git_dir, index) = (git_dir.to_str().unwrap(), index.to_str().unwrap());
    // What a hook in this very checkout passes, so fastgate's own git calls accept it.
    let (doc, out) = sample.json_env(
        &["run", "lane.t"],
        &[
            LIGHT_JOBS,
            ("GIT_DIR", git_dir),
            ("GIT_INDEX_FILE", index),
            ("GIT_PREFIX", "caller/"),
            ("GIT_CONFIG_PARAMETERS", "'core.bare'='true'"),
        ],
    );
    let log = |i: usize| {
        doc["steps"][i]["log"]
            .as_str()
            .or(doc["targets"][i]["log"].as_str())
            .map(|log| std::fs::read_to_string(log).unwrap_or_default())
    };
    assert_eq!(code(&out), 0, "{doc}\n{:?}", log(0));
}
