//! A small machine that runs the tests also runs every kind of check.

use super::{kind, rust_project};
use crate::common::{document, fixture, guard_off};

/// A case, a compiler job and the worker each need their part of the first grant. Nothing here says
/// how large that is, so the program's own sizes count.
#[test]
fn a_run_of_every_kind_passes_on_a_small_machine_where_the_tests_alone_do() {
    if guard_off() {
        return;
    }
    for machine in [
        "cpu=8 memory=16384MiB",
        "cpu=4 memory=8192MiB",
        "cpu=2 memory=4096MiB",
    ] {
        let sample = rust_project(machine);
        sample.write("go", "");
        for only in [&["--only", "tests"][..], &[]] {
            let out = sample
                .kept_command()
                .args(["run", "--no-cache", "--json"])
                .args(only)
                .envs(fixture::tool_homes())
                .output()
                .unwrap();
            let (doc, exit) = document(&out);
            assert_eq!(exit, 0, "{machine}, {only:?}: {doc:#}");
            assert_eq!(kind(&doc, "tests")["status"], "passed", "{doc:#}");
            assert_eq!(doc["cases"]["passed"], 4, "{doc:#}");
        }
    }
}
