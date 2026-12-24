//! What a web target's key counts, shown through the stand-in.

use super::{Project, case};
use crate::common::commit;
use serde_json::{Value, json};

/// A new file that Git does not track yet, inside the target's boundary, runs the target again
/// with no reads table: the look lists untracked files beside the tracked ones, so the file joins
/// the key's own files. No test imports it, so nothing else in the key moves.
#[test]
fn a_new_untracked_file_in_the_boundary_runs_the_target_again() {
    let project = Project::new("runner = 'vitest'\nparallel = false");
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

#[test]
fn vitest_under_bun_keys_the_runtime_that_starts_the_local_script() {
    let project = Project::new("runner = 'vitest'\nruntime = 'bun'\npaths=['src']");
    commit(project.sample.dir.path(), "web");
    project.reports(&[&case("a", "passed", 1)]);
    std::fs::remove_file(project.bin.path().join("node")).unwrap();
    let run = |state: &str| {
        let (doc, exit) = project.run(&[]);
        assert_eq!(exit, 0, "{doc}");
        assert_eq!(doc["targets"][0]["cache"]["state"], state, "{doc}");
    };
    run("fresh");
    let args = project.told("args");
    let argv = args.lines().collect::<Vec<_>>();
    assert_eq!(&argv[..2], ["--no-env-file", "--bun"]);
    assert!(argv[2].ends_with("/vitest.mjs"), "{args}");
    assert_eq!(&argv[3..5], ["run", "src"]);
    run("reused");
    crate::common::write_script(
        &project.bin.path().join("bun"),
        &super::TOOL.replace("v24.0.0", "v24.0.1"),
    );
    run("fresh");
}
