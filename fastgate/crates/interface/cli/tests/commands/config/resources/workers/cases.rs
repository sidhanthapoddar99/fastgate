//! A copy of a service lives as long as its test, and never as long as the next one.
use super::service::{copies, fixture};
use super::*;

/// The line of the client that notes the end of its test.
const NOTES: &str = "echo \"test ${DATABASE_URL##*/}\" >> \"$LOG/log\"\n";

/// Has the client do `more` just before it notes its end.
fn before_its_end(p: &Project, more: &str) {
    edit(p, "client.sh", NOTES, &format!("{more}\n{NOTES}"));
}

#[test]
fn two_tests_hold_a_copy_each_at_the_same_time() {
    if common::guard_off() {
        return;
    }
    fixture(|p, state, env| {
        let barrier = Barrier::new();
        let meet = format!("case \"$1\" in *0.txt | *1.txt) {} ;; esac", barrier.line);
        before_its_end(p, &meet);
        std::thread::scope(|scope| {
            let run = scope.spawn(|| barrier.beside(|| p.run(&["run", "api.a", "--json"], env)));
            let both = [barrier.reached(), barrier.reached()];
            assert!(copies(state).len() >= 2);
            for held in both {
                go_on(held);
            }
            let out = run.join().unwrap();
            assert!(out.status.success(), "{}", common::stdout(&out));
        });
        assert_eq!(said(state, "test").len(), 5);
        assert_eq!(copies(state), Vec::<String>::new());
    });
}

/// The test holds a lock on its copy, and the command that ends the copy finds it free.
#[test]
fn a_cancelled_test_ends_before_its_copy_does() {
    fixture(|p, state, env| {
        let barrier = Barrier::new();
        let locks = format!(
            "python3 -c \"import fcntl,socket,sys; f=open(sys.argv[1]); fcntl.flock(f,fcntl.LOCK_EX); \
             s=socket.create_connection(('127.0.0.1',{}),40); s.settimeout(None); \
             s.sendall(b'x'); s.recv(1)\" \"$file\"",
            barrier.port
        );
        before_its_end(p, &locks);
        let looks = "drop)\n    python3 -c \"import fcntl,sys; \
                     fcntl.flock(open(sys.argv[1]),fcntl.LOCK_EX|fcntl.LOCK_NB)\" \
                     \"$EVENTS/$DB_NAME/${DATABASE_URL##*/}\" || { say 'early end'; exit 1; }\n";
        edit(p, "service.sh", "drop)\n", looks);
        let args = ["run", "api.own", "--json"];
        std::thread::scope(|scope| {
            let run = scope.spawn(|| barrier.beside(|| p.run(&args, env)));
            let mut held = barrier.reached();
            cancel(p, env);
            assert_eq!(held.read(&mut [0]).unwrap_or(0), 0, "the test ended");
            assert!(!run.join().unwrap().status.success());
        });
        passed(p, GC, env);
        assert_eq!(said(state, "early"), Vec::<String>::new());
        assert_eq!(said(state, "test"), Vec::<String>::new());
        assert_eq!(copies(state), Vec::<String>::new());
    });
}

#[test]
fn a_test_that_hangs_ends_at_the_limit_of_its_group_and_gives_its_copy_back() {
    for (name, run) in [
        ("api.own", "run: [sh, client.sh]\n"),
        ("api.a", "each: [cases/*.txt]\n"),
    ] {
        fixture(|p, state, env| {
            let api = ".fastgate/boundaries/api.yaml";
            let text = fs::read_to_string(p.dir.path().join(api)).unwrap();
            let limited = text.replace(run, &format!("{run}    limit: 10s\n"));
            assert_ne!(text, limited);
            common::write(p.dir.path(), api, &limited);
            before_its_end(p, "sleep 200");
            let began = std::time::Instant::now();
            let doc = failed(p, &["run", name, "--json"], env);
            assert!(began.elapsed().as_secs() < 150, "it ran to its own end");
            assert_eq!(said(state, "test"), Vec::<String>::new(), "{doc:#}");
            assert!(!said(state, "made").is_empty(), "{doc:#}");
            assert_eq!(copies(state), Vec::<String>::new(), "{name}: {doc:#}");
        });
    }
}

#[test]
fn a_red_test_does_not_hand_its_copy_on() {
    fixture(|p, state, env| {
        before_its_end(p, "case \"$1\" in *0.txt) exit 1 ;; esac");
        let args = ["run", "api.a", "--no-fail-fast", "--json"];
        let (doc, out) = p.json(&args, env);
        assert_eq!(out.status.code(), Some(1), "{doc:#}");
        // The client finds the first data in its copy, or it is red too.
        assert_eq!(said(state, "test").len(), 4, "{doc:#}");
        assert_eq!(copies(state), Vec::<String>::new());
    });
}

/// Only the test that is asked for gets a copy.
#[test]
fn a_filter_leaves_the_other_tests_without_a_copy() {
    fixture(|p, state, env| {
        let one = ["run", "api.a", "--filter", "1.txt", "--json"];
        let doc = passed(p, &one, env);
        assert_eq!(said(state, "test").len(), 1, "{doc:#}");
        assert_eq!(said(state, "made"), said(state, "drop"), "{doc:#}");
        let all = passed(p, &["run", "api.a", "--json"], env);
        let own = std::collections::BTreeSet::from_iter(said(state, "test"));
        assert!(own.len() >= 5, "each has its own: {own:?} {all:#}");
    });
}

/// A failure waits for the end of no service, so the run graph has all of it.
#[test]
fn a_red_check_beside_a_service_has_its_row_in_the_run_graph() {
    fixture(|p, _, env| {
        common::write(p.dir.path(), "client.sh", "exit 1\n");
        common::commit(p.dir.path(), "both checks fail");
        let names = ["api.whole", "api.own"];
        let args = [&["run", "--no-fail-fast", "--json"][..], &names].concat();
        failed(p, &args, env);
        let doc = failed(p, &args, env);
        for name in names {
            let why = &common::target(&doc, name)["cache"]["why"];
            assert!(
                why.as_str()
                    .unwrap()
                    .contains("this work failed, or its run was lost, since its last green"),
                "{doc}"
            );
        }
    });
}
