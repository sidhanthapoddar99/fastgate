//! A command of a service that hangs ends at the service's own `limit`.
use super::service::{copies, fixture};
use super::*;
use std::time::Instant;

const RUN: &[&str] = &["run", "api.own", "--json"];

/// Gives the service a limit, and has it hang at `word` while `ROOT/hang` is there.
fn limited(p: &Project, state: &Path, word: &str) {
    let service = ".fastgate/resources/database.yaml";
    edit(
        p,
        service,
        "    at-once: 3\n",
        "    at-once: 3\n    limit: 4s\n",
    );
    let hangs = "    test ! -f \"$EVENTS/hang\" || { echo 'it hangs'; exec sleep 100; }\n";
    edit(p, "service.sh", word, &format!("{word}{hangs}"));
    mark(state, "hang");
}

/// The tests passed, and still nobody knows whether their copies are gone.
#[test]
fn a_cleanup_that_hangs_ends_at_the_limit_and_leaves_no_pass() {
    for (name, tests) in [("api.own", 1), ("api.a", 5)] {
        fixture(|p, state, env| {
            let run = ["run", name, "--json"];
            limited(p, state, "drop)\n");
            let began = Instant::now();
            let (doc, out) = p.json(&run, env);
            assert!(began.elapsed().as_secs() < 90, "it ran to its own end");
            assert_eq!(out.status.code(), Some(3), "{doc:#}");
            let told = doc["diagnostics"].to_string();
            assert!(told.contains("it hangs"), "{told}");
            assert_eq!(said(state, "test").len(), tests);
            assert!(copies(state).len() >= tests, "{doc:#}");

            unmark(state, "hang");
            passed(p, GC, env);
            assert_eq!((kept(p, env), copies(state).len()), (0, 0));
            let doc = passed(p, &run, env);
            let ran = said(state, "test").len();
            assert_eq!(ran, 2 * tests, "no pass was kept: {doc:#}");
        });
    }
}

#[test]
fn a_start_and_a_refresh_that_hang_end_at_the_limit_and_leave_nothing() {
    for word in ["start)\n", "copy)\n"] {
        fixture(|p, state, env| {
            limited(p, state, word);
            let began = Instant::now();
            let told = failed(p, RUN, env)["diagnostics"].to_string();
            assert!(began.elapsed().as_secs() < 90, "it ran to its own end");
            assert!(told.contains("it hangs"), "{told}");
            assert_eq!(said(state, "test"), Vec::<String>::new());
            passed(p, GC, env);
            assert_eq!((kept(p, env), copies(state).len()), (0, 0));
        });
    }
}
