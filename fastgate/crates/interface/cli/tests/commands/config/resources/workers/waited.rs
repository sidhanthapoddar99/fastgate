//! What a run that waits for memory does with the copies that an ended run could not end. Their one
//! automatic retry failed too, so every other run leaves them alone.
use super::held::{OWN, waits};
use super::room::{asks, refused};
use super::service::{copies, fixture};
use super::*;
use std::time::Duration;

/// A run whose copy does not end while `ROOT/full` is there, and a service with much memory.
fn stuck(p: &Project, state: &Path, env: Env) {
    memory(p, "40GiB");
    let full = "{ echo \"no space left for a connection\"; exit 1; }";
    let told = full.replacen("echo", "say failed \"${DATABASE_URL##*/}\"; echo", 1);
    edit(p, "service.sh", full, &told);
    mark(state, "full");
    failed(p, OWN, env);
    assert_eq!(copies(state).len(), 1);
    assert_eq!(said(state, "failed").len(), 2, "the run tried it twice");
}

#[test]
fn a_run_that_waits_ends_a_copy_whose_retry_failed() {
    fixture(|p, state, env| {
        stuck(p, state, env);
        unmark(state, "full");
        let doc = asks(p, "96GiB", env);
        assert!(!refused(&doc), "{doc:#}");
        assert_eq!(said(state, "drop").len(), 1, "{doc:#}");
        assert_eq!(said(state, "remove").len(), 1, "{doc:#}");
        assert!(!doc.to_string().contains("remains charged"), "{doc:#}");
        assert_eq!(kept(p, env), 0);
    });
}

/// The end of a service that nobody uses takes the copy along, as with `resources gc`.
#[test]
fn a_run_that_waits_ends_a_service_though_its_copy_still_does_not_end() {
    fixture(|p, state, env| {
        stuck(p, state, env);
        let doc = asks(p, "96GiB", env);
        assert!(!refused(&doc), "{doc:#}");
        assert_eq!(said(state, "failed").len(), 3, "once more: {doc:#}");
        assert_eq!(said(state, "remove").len(), 1, "{doc:#}");
        assert!(!doc.to_string().contains("remains charged"), "{doc:#}");
        assert_eq!((kept(p, env), copies(state).len()), (0, 0));
    });
}

#[test]
fn a_run_that_waits_tries_a_copy_once_and_leaves_a_service_in_use() {
    fixture(|p, state, env| {
        let barrier = Barrier::new();
        waits(p, &barrier);
        stuck(p, state, env);
        let tries = || said(state, "failed").len();
        let wants = ["queue", "exec", "--json", "--memory", "96GiB", "--", "true"];
        mark(state, "held");
        std::thread::scope(|scope| {
            let run = scope.spawn(|| barrier.beside(|| p.run(OWN, env)));
            let held = barrier.reached();
            unmark(state, "held");
            assert_eq!(tries(), 2, "a run that starts leaves it alone");
            // One that does not wait says at once what is in its way.
            let doc = asks(p, "96GiB", env);
            assert!(refused(&doc), "{doc:#}");
            let why = "remains charged: resource stop failed (exit 1)";
            assert!(doc.to_string().contains(why), "{doc:#}");
            assert_eq!(tries(), 3, "{doc:#}");
            let waiter = scope.spawn(|| p.run(&wants, env));
            fastgate_base::test_wait::until("the run that waits tried it", || tries() == 4);
            // It looks again every second.
            std::thread::sleep(Duration::from_millis(2500));
            assert_eq!(tries(), 4, "it tried the same copy again");
            assert_eq!(said(state, "remove"), Vec::<String>::new());
            go_on(held);
            assert!(!run.join().unwrap().status.success());
            let out = waiter.join().unwrap();
            assert!(out.status.success(), "{}", common::stdout(&out));
        });
        assert_eq!(said(state, "remove").len(), 1);
        assert_eq!((kept(p, env), copies(state).len()), (0, 0));
    });
}
