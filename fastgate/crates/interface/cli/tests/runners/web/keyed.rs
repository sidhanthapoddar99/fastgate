//! What a web target's key counts, shown through the stand-in.

use super::{Project, case};
use crate::common::commit;
use serde_json::{Value, json};

/// A new file that Git does not track yet, inside the target's boundary, runs the target again
/// with no reads table: the look lists untracked files beside the tracked ones, so the file joins
/// the key's own files. No test imports it, so nothing else in the key moves.
#[test]
fn a_new_untracked_file_in_the_boundary_runs_the_target_again() {
    let project = Project::new("runner = 'vitest'\nthreads = 1");
    commit(project.sample.dir.path(), "web");
    project.reports(&[&case("a", "passed", 1)]);
    let cache = |want: &str| -> Value {
        let (doc, exit) = project.run(&[]);
        assert_eq!(exit, 0, "{doc:#}");
        let cache = doc["targets"][0]["cache"].clone();
        assert_eq!(cache["state"], want, "{doc:#}");
        cache
    };
    cache("fresh");
    cache("reused");
    project.sample.write("new.ts", "export const fresh = 1;");
    assert_eq!(cache("fresh")["changed"], json!(["files"]));
    cache("reused");
}
