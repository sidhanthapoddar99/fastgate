//! What `fastgate check` says of a step that does not name what it reads.

use super::*;

const STEPPED: &str = "[boundary.front]\npaths = ['web/**']\n[boundary.all]\npaths = ['**']\n\
[target.ui]\nboundary = 'front'\nrunner = 'command'\ncommand = ['true']\nneeds = ['schema']\n\
[target.whole]\nboundary = 'all'\nrunner = 'command'\ncommand = ['true']\nneeds = ['schema']\n\
[step.schema]\ncommand = ['true']\n";

fn project(config: &str) -> Project {
    let project = Project::new(&[
        ("fastgate.toml", config),
        ("web/page.ts", "own"),
        ("api/schema.sql", "another lane's"),
        (".gitignore", "/local/\n"),
    ]);
    project.git(&["commit", "-qm", "a step before two targets"]);
    project
}

fn hints(project: &Project, word: &str) -> Vec<String> {
    let (doc, out) = project.json(&["check", "--json"], &[]);
    assert_eq!(out.status.code(), Some(0), "{doc}");
    let hints = doc["hints"].as_array().into_iter().flatten();
    let hints = hints.filter_map(Value::as_str).map(str::to_owned);
    hints.filter(|hint| hint.contains(word)).collect()
}

/// The warning says it. Nothing beside it says the same once more, nor tells to run the command
/// that is just running.
#[test]
fn a_recipe_without_writes_is_told_once() {
    let project = Project::new(&[
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/recipes/types.yaml", "run: ['true']\nreads: []\n"),
        (
            ".fastgate/recipes/always.yaml",
            "run: ['true']\nreads: []\nwrites: [a.txt]\nreuse: false\n",
        ),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: ['**']\ncustom:\n  unit: { type: test, run: ['true'], reads: [], recipes: [types, always] }\n",
        ),
    ]);
    project.git(&["commit", "-qm", "two recipes"]);
    for command in ["check", "plan"] {
        let out = project.run(&[command], &[]);
        let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), stderr(&out));
        assert_eq!(out.status.code(), Some(0), "{said}");
        assert_eq!(said.matches("the recipe `types`").count(), 1, "{said}");
        assert_eq!(said.matches("the recipe `always`").count(), 1, "{said}");
        let itself = command == "check" && said.contains("run fastgate check\n");
        assert!(!itself, "{said}");
    }
}

/// A target that counts every listed file misses no edit to what the step reads.
#[test]
fn check_names_a_step_without_inputs_before_a_narrow_boundary() {
    let found = hints(&project(STEPPED), "the recipe `schema`");
    let [hint] = found.as_slice() else {
        panic!("one hint: {found:?}")
    };
    assert!(
        hint.contains("outside the boundary of `ui`, an edit"),
        "{hint}"
    );
    assert!(hint.contains("fastgate check --reads ui"), "{hint}");
    let named = format!("{STEPPED}inputs = ['api/schema.sql']\n");
    assert_eq!(hints(&project(&named), "the recipe `schema`"), [""; 0]);
}
