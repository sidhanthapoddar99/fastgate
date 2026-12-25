//! What `fastgate check` says of a recipe that does not name what it writes.

use super::*;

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
