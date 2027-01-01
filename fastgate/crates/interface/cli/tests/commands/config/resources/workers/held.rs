//! A kept service while a check uses it, and what a run leaves that ends in the middle.
use super::service::{copies, fixture};
use super::*;

pub(super) const OWN: &[&str] = &["run", "api.own", "--no-cache", "--json"];
const WHOLE: &[&str] = &["run", "api.whole", "--no-cache", "--json"];

/// Has the client wait at `barrier` while `ROOT/held` is there.
pub(super) fn waits(p: &Project, barrier: &Barrier) {
    let notes = "echo \"test ${DATABASE_URL##*/}\" >> \"$LOG/log\"\n";
    let line = &barrier.line;
    let waits = format!("test ! -f \"$LOG/held\" || {line}\n{notes}");
    edit(p, "client.sh", notes, &waits);
}

#[test]
fn a_service_is_not_ended_while_a_check_uses_it() {
    fixture(|p, state, env| {
        let barrier = Barrier::new();
        waits(p, &barrier);
        mark(state, "held");
        std::thread::scope(|scope| {
            let run = scope.spawn(|| barrier.beside(|| p.run(OWN, env)));
            let held = barrier.reached();
            unmark(state, "held");
            // Another run uses it beside the first one, and nobody takes it away from either.
            passed(p, WHOLE, env);
            p.run(GC, env);
            assert_eq!(said(state, "remove"), Vec::<String>::new());
            assert_eq!(copies(state).len(), 1);
            go_on(held);
            let out = run.join().unwrap();
            assert!(out.status.success(), "{}", common::stdout(&out));
        });
        assert_eq!(said(state, "start").len(), 1);
        passed(p, GC, env);
        assert_eq!(said(state, "remove").len(), 1);
    });
}

/// A run that finds the service broken waits until the check that still uses it has ended, and
/// starts a new one then.
#[test]
fn a_broken_service_that_a_check_uses_is_replaced_after_that_check() {
    fixture(|p, state, env| {
        let (barrier, asked) = (Barrier::new(), Barrier::new());
        waits(p, &barrier);
        let dead = format!(
            "ready)\n    test ! -f \"$EVENTS/dead-$DB_NAME\" || {{ {}; exit 1; }}\n",
            asked.line
        );
        edit(p, "service.sh", "ready)\n", &dead);
        mark(state, "held");
        std::thread::scope(|scope| {
            let run = scope.spawn(|| barrier.beside(|| p.run(OWN, env)));
            let held = barrier.reached();
            unmark(state, "held");
            let first = said(state, "ready").remove(0);
            mark(state, &format!("dead-{first}"));
            let next = scope.spawn(|| asked.beside(|| p.run(WHOLE, env)));
            go_on(asked.reached());
            std::thread::sleep(std::time::Duration::from_millis(500));
            assert_eq!(said(state, "remove"), Vec::<String>::new());
            go_on(held);
            for run in [run, next] {
                let out = run.join().unwrap();
                assert!(out.status.success(), "{}", common::stdout(&out));
            }
            assert_eq!(said(state, "remove"), [first]);
        });
        assert_eq!(said(state, "start").len(), 2);
        assert_eq!(copies(state), Vec::<String>::new());
    });
}

/// Waits until every killed run is one that a collection takes: its processes are gone, and so is
/// its hold on its lease, which can last a moment longer on a busy machine.
fn retired(env: Env) {
    let store = queue(env);
    fastgate_base::test_wait::until("a collection sees every killed run as ended", || {
        let left = store.registered_services().unwrap().len();
        store.abandoned_services_matching("").unwrap().len() == left
    });
}

/// What the commands made so far has its end, and nobody made a copy or ran a check.
#[test]
fn a_run_that_is_stopped_while_a_service_starts_leaves_nothing() {
    for cancels in [true, false] {
        fixture(|p, state, env| {
            let barrier = Barrier::new();
            let made = "    cp seed.txt";
            let waits = format!("    test ! -f \"$EVENTS/held\" || {}\n{made}", barrier.line);
            edit(p, "service.sh", made, &waits);
            mark(state, "held");
            if cancels {
                std::thread::scope(|scope| {
                    let run = scope.spawn(|| barrier.beside(|| p.run(OWN, env)));
                    let mut held = barrier.reached();
                    cancel(p, env);
                    let read = held.read(&mut [0]).unwrap_or(0);
                    assert_eq!(read, 0, "the command itself ended");
                    assert!(!run.join().unwrap().status.success());
                });
            }
            // The command of the killed run goes on waiting until the collection ends it.
            let killed = (!cancels).then(|| barrier.kills(p, OWN, env));
            if !cancels {
                retired(env);
            }
            unmark(state, "held");
            passed(p, GC, env);
            drop(killed);
            assert_eq!(said(state, "remove").len(), 1, "cancelled: {cancels}");
            assert_eq!((kept(p, env), copies(state).len()), (0, 0));
            for word in ["start", "copy", "test"] {
                assert_eq!(said(state, word), Vec::<String>::new(), "{word}");
            }
            assert!(queue(env).registered_services().unwrap().is_empty());
            passed(p, OWN, env);
        });
    }
}

/// A record that does not say when it was written leaves open whether its processes still run.
#[test]
fn a_killed_run_whose_end_cannot_be_told_is_named_by_a_collection() {
    fixture(|p, state, env| {
        let barrier = Barrier::new();
        waits(p, &barrier);
        mark(state, "held");
        let killed = barrier.kills(p, OWN, env);
        retired(env);
        drop(killed);
        let records = queue(env).root().join("leases");
        let records = fs::read_dir(records).unwrap().map(|e| e.unwrap().path());
        let records = records.filter(|path| path.extension().is_some_and(|e| e == "run"));
        let records: Vec<_> = records
            .map(|path| (fs::read(&path).unwrap(), path))
            .collect();
        for (text, path) in &records {
            let mut record: Value = serde_json::from_slice(text).unwrap();
            record["boot_id"] = Value::Null;
            fs::write(path, record.to_string()).unwrap();
        }
        let (doc, out) = p.json(GC, env);
        assert_eq!(out.status.code(), Some(3), "{doc:#}");
        assert!(doc.to_string().contains("is not known"), "{doc:#}");
        assert_eq!(said(state, "remove"), Vec::<String>::new());
        for (text, path) in records {
            fs::write(path, text).unwrap();
        }
        passed(p, GC, env);
        assert_eq!(said(state, "remove").len(), 1);
    });
}

/// Its processes may still run, so its own end waits until somebody has shown them gone.
#[test]
fn a_command_whose_end_nobody_saw_is_followed_by_the_cleanup_only_later() {
    for word in ["start", "copy"] {
        fixture(|p, state, env| {
            let unseen = [env, &[("FG_TEST_UNPROVED_RETIREMENT", word)]].concat();
            let doc = failed(p, OWN, &unseen);
            assert_eq!(said(state, "test"), Vec::<String>::new(), "{doc:#}");
            assert_eq!(
                said(state, "remove"),
                Vec::<String>::new(),
                "{word}: {doc:#}"
            );
            if word == "copy" {
                let told = doc["diagnostics"].to_string();
                assert!(told.contains("cleanup awaits verified"), "{told}");
            }
            passed(p, GC, env);
            assert_eq!(said(state, "remove").len(), 1, "{word}");
            assert_eq!((kept(p, env), copies(state).len()), (0, 0), "{word}");
        });
    }
}

/// The run that was killed cannot give its copy back, and a second one is killed while it does. The
/// third one still ends it, with the files that the service started with. The commands of the killed
/// runs go on waiting meanwhile, so none of their workers comes further.
#[test]
fn a_copy_of_a_killed_run_ends_though_the_run_that_ends_it_is_killed_too() {
    fixture(|p, state, env| {
        let (barrier, ending) = (Barrier::new(), Barrier::new());
        waits(p, &barrier);
        let waits = format!(
            "drop)\n    test ! -f \"$EVENTS/ending\" || {}\n",
            ending.line
        );
        edit(p, "service.sh", "drop)\n", &waits);
        mark(state, "held");
        let first = barrier.kills(p, OWN, env);
        retired(env);
        unmark(state, "held");
        let left = copies(state);
        assert_eq!(left.len(), 1, "the killed run left its copy");
        mark(state, "ending");
        let second = ending.kills(p, WHOLE, env);
        retired(env);
        unmark(state, "ending");
        assert_eq!(copies(state), left);

        edit(p, "service.sh", "say \"drop", "say \"changed");
        passed(p, WHOLE, env);
        drop((first, second));
        assert_eq!(copies(state), Vec::<String>::new());
        assert_eq!(said(state, "drop"), left, "with the script of before");
        assert_eq!(said(state, "changed").len(), 1, "the copy of the last run");
    });
}
