//! A kept service holds memory of the machine: it gives it back when others need it, or when nobody
//! used the service for long.
use super::service::fixture;
use super::*;

const RUN: &[&str] = &["run", "api.own", "--no-cache", "--json"];

/// Asks the queue for this much memory, now or never. The fixed machine has 128 GiB, and 8 GiB of
/// them stay free.
pub(super) fn asks(p: &Project, size: &str, env: Env) -> Value {
    let words = [
        "queue",
        "exec",
        "--json",
        "--no-wait",
        "--threads",
        "1",
        "--memory",
        size,
        "--",
        "true",
    ];
    let (doc, out) = p.json(&words, env);
    assert_eq!(
        !out.status.success(),
        doc.to_string().contains("FG8004"),
        "{doc:#}"
    );
    doc
}

pub(super) fn refused(doc: &Value) -> bool {
    doc.to_string().contains("FG8004")
}

/// Has the end of the service wait at `barrier` while `ROOT/held` is there.
fn waits(p: &Project, state: &Path, barrier: &Barrier) {
    let waits = format!(
        "remove)\n    test ! -f \"$EVENTS/held\" || {}\n",
        barrier.line
    );
    edit(p, "service.sh", "remove)\n", &waits);
    mark(state, "held");
}

#[test]
fn a_service_that_nobody_used_for_long_is_replaced_by_the_next_run() {
    fixture(|p, state, env| {
        passed(p, RUN, env);
        let kept = fs::File::open(folder(p)).unwrap();
        kept.set_modified(std::time::SystemTime::UNIX_EPOCH)
            .unwrap();
        passed(p, RUN, env);
        assert_eq!(said(state, "start").len(), 2);
        assert_eq!(said(state, "remove").len(), 1);
    });
}

#[test]
fn a_kept_service_makes_room_before_somebody_waits_for_memory() {
    fixture(|p, state, env| {
        memory(p, "40GiB");
        passed(p, RUN, env);
        assert_eq!(said(state, "remove"), Vec::<String>::new());
        assert!(!refused(&asks(p, "96GiB", env)));
        assert_eq!(said(state, "remove").len(), 1);
    });
}

/// It may still run, so its memory is not free.
#[test]
fn a_service_that_does_not_end_keeps_its_memory() {
    fixture(|p, state, env| {
        edit(
            p,
            "service.sh",
            "remove)\n",
            "remove)\n    test ! -f \"$EVENTS/stays\"\n",
        );
        memory(p, "40GiB");
        passed(p, RUN, env);
        mark(state, "stays");
        assert!(refused(&asks(p, "96GiB", env)));
        assert_eq!(kept(p, env), 1);
        unmark(state, "stays");
        passed(p, GC, env);
        assert_eq!(kept(p, env), 0);
        assert!(!refused(&asks(p, "96GiB", env)));
    });
}

/// Beside a kept service of 1 GiB this fits, and nothing more does.
const REST: &str = "121728MiB";

/// Its end is work too, with a grant of its own that nobody can cancel halfway.
#[test]
fn the_end_of_a_service_has_a_grant_until_it_is_over() {
    fixture(|p, state, env| {
        memory(p, "1GiB");
        let barrier = Barrier::new();
        waits(p, state, &barrier);
        passed(p, RUN, env);
        assert!(!refused(&asks(p, REST, env)));
        std::thread::scope(|scope| {
            let gc = scope.spawn(|| barrier.beside(|| p.run(GC, env)));
            let held = barrier.reached();
            assert!(refused(&asks(p, REST, env)), "it works beside the service");
            let leases = queue(env).scan().unwrap().leases;
            assert!(leases.iter().any(|lease| lease.lease.kept_service()));
            let work = leases.iter().find(|lease| lease.lease.grant.threads == 1);
            let work = work.expect("the lease of the end").lease.run();
            let cancel = p.run(&["queue", "cancel", work.as_str(), "--json"], env);
            assert!(!cancel.status.success(), "it was cancelled halfway");
            go_on(held);
            let out = gc.join().unwrap();
            assert!(out.status.success(), "{}", common::stdout(&out));
        });
        assert_eq!(said(state, "remove").len(), 1);
    });
}

#[test]
fn a_service_whose_end_was_killed_stays_charged_until_somebody_ends_it() {
    fixture(|p, state, env| {
        memory(p, "1GiB");
        let barrier = Barrier::new();
        waits(p, state, &barrier);
        passed(p, RUN, env);
        drop(barrier.kills(p, GC, env));
        unmark(state, "held");
        assert!(
            !refused(&asks(p, REST, env)),
            "only the work gave its memory back"
        );
        assert_eq!(queue(env).registered_services().unwrap().len(), 1);
        assert_eq!(said(state, "remove"), Vec::<String>::new());
        passed(p, GC, env);
        assert_eq!(said(state, "remove").len(), 1);
        assert!(queue(env).registered_services().unwrap().is_empty());
    });
}
