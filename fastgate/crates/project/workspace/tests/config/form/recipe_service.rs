//! Load-time checks where recipes and services meet on the same files.

use super::Project;

const API: &str = ".fastgate/boundaries/api.yaml";
const GEN: &str = ".fastgate/recipes/gen.yaml";
const DB: &str = ".fastgate/resources/db.yaml";

/// A recipe and a service that both write the same file, or where the recipe reads a file the
/// service writes, are refused at load with file and line.
#[test]
fn recipe_and_service_touching_same_file_is_an_error_at_load() {
    // Recipe writes and service writes overlap.
    let both_write = Project::new(&[
        (API, "paths: [api/**]\n"),
        (
            GEN,
            "run: [[make]]\nreads: [src/**]\nwrites: [out/schema.sql]\n",
        ),
        (
            DB,
            "services:\n  pg:\n    run: [[serve]]\n    reads: []\n    writes: [out/schema.sql]\n",
        ),
    ]);
    let faults = both_write.faults();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(
        faults[0].contains("gen")
            && faults[0].contains("db.pg")
            && faults[0].contains("out/schema.sql"),
        "{faults:?}"
    );

    // Recipe reads what a service writes.
    let recipe_reads_service_writes = Project::new(&[
        (API, "paths: [api/**]\n"),
        (
            GEN,
            "run: [[make]]\nreads: [state/port.txt]\nwrites: [out/a.txt]\n",
        ),
        (
            DB,
            "services:\n  pg:\n    run: [[serve]]\n    reads: []\n    writes: [state/**]\n",
        ),
    ]);
    let faults = recipe_reads_service_writes.faults();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(
        faults[0].contains("gen")
            && faults[0].contains("db.pg")
            && faults[0].contains("state/port.txt"),
        "{faults:?}"
    );
}

/// A service that reads what a recipe makes is refused when a group uses the service (directly or
/// through `depends-on`) without naming that recipe, and allowed when the group names the recipe.
#[test]
fn service_reading_recipe_output_without_recipe_on_group_is_an_error_at_load() {
    let recipe = "run: [[make]]\nreads: [src/**]\nwrites: [gen/schema.sql]\n";
    let services = "\
services:
  base:
    run: [[serve]]
    reads: [gen/schema.sql]
  app:
    depends-on: [base]
    run: [[serve]]
    reads: []
";
    // Direct use without naming the recipe: error at load.
    let direct = Project::new(&[
        (GEN, recipe),
        (DB, services),
        (
            API,
            "paths: [api/**]\ncustom:\n  t: { type: test, run: [true], reads: [], resources: [db.base] }\n",
        ),
    ]);
    let faults = direct.faults();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(
        faults[0].contains("api.t") && faults[0].contains("db.base") && faults[0].contains("gen"),
        "{faults:?}"
    );

    // Transitive use via `depends-on` without naming the recipe: error at load.
    let transitive = Project::new(&[
        (GEN, recipe),
        (DB, services),
        (
            API,
            "paths: [api/**]\ncustom:\n  t: { type: test, run: [true], reads: [], resources: [db.app] }\n",
        ),
    ]);
    let faults = transitive.faults();
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(
        faults[0].contains("api.t") && faults[0].contains("db.base") && faults[0].contains("gen"),
        "{faults:?}"
    );

    // Naming the recipe on the group makes it load cleanly.
    let ok = Project::new(&[
        (GEN, recipe),
        (DB, services),
        (
            API,
            "paths: [api/**]\ncustom:\n  t: { type: test, run: [true], reads: [], recipes: [gen], resources: [db.app] }\n",
        ),
    ]);
    ok.loaded();
}
