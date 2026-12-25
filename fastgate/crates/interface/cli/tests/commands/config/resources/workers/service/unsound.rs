//! A service that died, vanished or refuses to end a copy, and a test that dies on its copy.
use super::crash::{ROOM, before, green};
use super::*;
use fastgate_base::test_wait::until;
use std::time::Duration;

/// Takes the data of the running service away in one step, as a crash of its server does.
fn vanish(state: &Path) {
    let started = said(state, "start");
    let (name, _) = started.last().unwrap().split_once(' ').unwrap();
    fs::rename(state.join(name), state.join(format!("gone-{name}"))).unwrap();
}

/// A new one would meet the same limit, so the run that finds the kill does not make one.
#[test]
fn a_service_killed_for_memory_is_ended_and_only_the_next_run_starts_another() {
    fixture(|p, state, env| {
        let told = "    test ! -f \"$EVENTS/starved\" || \
                    { echo \"the server was killed for memory\"; exit 1; }\n";
        before(p, "service.sh", "    test -d \"$EVENTS/$DB_NAME\"", told);
        let starved = state.join("starved");
        for (round, group) in (1..).zip(["api.a", "api.whole"]) {
            let args = ["run", group, "--no-cache", "--json"];
            green(p, &args, env);
            assert_eq!(said(state, "start").len(), round, "{group}");
            fs::write(&starved, "").unwrap();
            let (doc, out) = p.json(&args, env);
            fs::remove_file(&starved).unwrap();
            assert!(!out.status.success(), "{group}: {doc:#}");
            let text = doc["diagnostics"].to_string();
            for told in ["database.fake", "killed for memory", "`container-memory`"] {
                assert!(text.contains(told), "{group}, {told}: {doc:#}");
            }
            let life = [said(state, "start").len(), said(state, "remove").len()];
            assert_eq!(life, [round, round], "{group}: {doc:#}");
        }
    });
}

#[test]
fn a_service_that_vanished_between_two_runs_is_made_anew_once() {
    fixture(|p, state, env| {
        let args = ["run", "api.a", "api.whole", "--no-cache", "--json"];
        green(p, &args, env);
        vanish(state);
        green(p, &args, env);
        green(p, &args, env);
        let started = said(state, "start");
        assert_eq!(started.len(), 2, "{started:?}");
        let gone = started[0].split_once(' ').unwrap().0;
        assert_eq!(said(state, "remove"), [gone], "its own cleanup still ran");
        assert_eq!(copies(state), Vec::<String>::new());
    });
}

/// Whoever holds a copy still ends it with what the old service gave.
#[test]
fn a_run_waits_for_the_users_of_a_vanished_service_before_it_makes_another() {
    fixture(|p, state, env| {
        let hold = state.join("hold");
        fs::write(&hold, "").unwrap();
        let half = [env, &[(ROOM.0, "cpu=2 memory=16GiB")]].concat();
        let env = &[env, &[ROOM]].concat();
        let (early, (doc, out)) = std::thread::scope(|scope| {
            // Its own tests cannot all pass, because their service is gone. It knows of half the
            // machine only, so that the next run starts beside it.
            let user = scope.spawn(|| p.run(&["run", "api.a"], &half));
            let busy = state.join("busy");
            until("a test has a copy", || busy.exists() || user.is_finished());
            vanish(state);
            let next = scope.spawn(|| p.json(&["run", "api.b", "--json"], env));
            until("the next run asked the service", || {
                said(state, "ready").len() > 1 || next.is_finished()
            });
            // Time for a new service that would come too early.
            std::thread::sleep(Duration::from_millis(500));
            let early = [said(state, "start").len(), said(state, "remove").len()];
            fs::remove_file(&hold).unwrap();
            user.join().unwrap();
            (early, next.join().unwrap())
        });
        assert_eq!(early, [1, 0], "{doc:#}");
        assert!(out.status.success(), "{doc:#} {}", stderr(&out));
        let life = [said(state, "start").len(), said(state, "remove").len()];
        assert_eq!(life, [2, 1], "{doc:#}");
        assert_eq!(copies(state), Vec::<String>::new());
    });
}

/// The end of the group ends the copy, and still nobody knows on what its test passed.
#[test]
fn a_cleanup_that_fails_once_runs_again_and_leaves_no_pass() {
    fixture(|p, state, env| {
        let fails = "    if test -f \"$EVENTS/fail-drop\"; then\n        \
                     rm -f \"$EVENTS/fail-drop\"\n        \
                     echo \"the server took no connection\"\n        exit 1\n    fi\n";
        before(p, "service.sh", "    test ! -f \"$EVENTS/full\"", fails);
        fs::write(state.join("fail-drop"), "").unwrap();
        let (doc, out) = p.json(&["run", "api.a", "--json"], env);
        assert_eq!(out.status.code(), Some(3), "{doc:#}");
        let text = doc.to_string();
        assert!(text.contains("the server took no connection"), "{doc:#}");
        assert_eq!(copies(state), Vec::<String>::new(), "{doc:#}");
        let ran = said(state, "test").len();
        green(p, &["run", "api.a", "--json"], env);
        assert_eq!(said(state, "test").len(), ran + 5, "no pass was kept");
        assert_eq!(said(state, "start").len(), 1, "the same service");
    });
}

#[test]
fn a_test_that_is_killed_leaves_no_copy() {
    fixture(|p, state, env| {
        let dies = "    test ! -f \"$LOG/die\" || \
                    case \"$1\" in *2.txt) kill -KILL $$ ;; esac\n";
        before(p, "client.sh", "    folder=${file%/*}", dies);
        fs::write(state.join("die"), "").unwrap();
        let args = ["run", "api.a", "--no-fail-fast", "--json"];
        let (doc, out) = p.json(&args, env);
        assert!(!out.status.success(), "{doc:#}");
        assert_eq!(copies(state), Vec::<String>::new(), "{doc:#}");
        fs::remove_file(state.join("die")).unwrap();
        green(p, &args, env);
        assert_eq!(copies(state), Vec::<String>::new());
        assert_eq!(said(state, "start").len(), 1, "the same service");
    });
}
