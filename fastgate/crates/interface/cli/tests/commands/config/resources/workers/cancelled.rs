//! Somebody cancels a run at any moment: its server ends, its folders go, and other runs and the
//! next one do not notice.
use super::background::{gone, served, servers};
use super::*;

#[derive(Clone, Copy, PartialEq)]
enum At {
    /// While a command asks whether the server is ready.
    Ready,
    /// While the check runs.
    Use,
    /// The same, and the process of fastgate that runs the check does not answer.
    Frozen,
    /// The same in a gate.
    FrozenGate,
}

/// Holds the check or the start of its service while `ROOT/hold` is there.
fn hold(p: &Project, at: At) -> Barrier {
    let barrier = Barrier::new();
    let line = &barrier.line;
    if at == At::Ready {
        let waits = format!("ready)\n    test ! -f \"$EVENTS/hold\" || {line}\n   ");
        edit(p, "web.sh", "ready)", &waits);
        return barrier;
    }
    let freeze = match at {
        At::Ready | At::Use => String::new(),
        // Its end must then come without its help.
        At::Frozen | At::FrozenGate => format!(
            "    test \"$(readlink /proc/$PPID/exe)\" = '{}'\n    kill -STOP \"$PPID\"\n",
            env!("CARGO_BIN_EXE_fastgate")
        ),
    };
    let waits = format!("set -eu\nif test -f \"$LOG/hold\"; then\n{freeze}    {line}\nfi\n");
    edit(p, "client.sh", "set -eu\n", &waits);
    barrier
}

fn cancelled(at: At) {
    let one = ["run", "api.a", "--no-cache", "--json"];
    let args = match at {
        At::FrozenGate => &["gate", "--test-target", "api.a", "--no-cache", "--json"][..],
        _ => &one,
    };
    served(|p, state, env| {
        let barrier = hold(p, at);
        mark(state, "hold");
        std::thread::scope(|scope| {
            let run = scope.spawn(|| barrier.beside(|| p.run(args, env)));
            let _held = barrier.reached();
            let server = servers(state).remove(0);
            assert!(server.iter().all(|path| path.exists()), "{server:?}");
            cancel(p, env);
            let out = run.join().unwrap();
            assert!(!out.status.success(), "{}", common::stdout(&out));
            gone(&server);
        });
        let scratch = Path::new(value(env, "FG_TEST_RUNTIME")).join("fastgate/scratch");
        let left = fs::read_dir(scratch).unwrap().flatten();
        let left: Vec<_> = left.filter(|entry| entry.path().is_dir()).collect();
        assert!(left.is_empty(), "{left:?}");
        assert_eq!(said(state, "test"), Vec::<String>::new());

        unmark(state, "hold");
        passed(p, &one, env);
        assert_eq!(said(state, "test").len(), 1);
    });
}

/// Does `work` while a run of another project holds a server of its own.
fn beside_another_run(work: impl FnOnce()) {
    served(|p, state, env| {
        let barrier = hold(p, At::Use);
        mark(state, "hold");
        std::thread::scope(|scope| {
            let run = scope.spawn(|| barrier.beside(|| p.run(&["run", "api.a", "--json"], env)));
            let held = barrier.reached();
            work();
            let server = &servers(state)[0];
            assert!(server.iter().all(|path| path.exists()), "{server:?}");
            go_on(held);
            let out = run.join().unwrap();
            assert!(out.status.success(), "{}", common::stdout(&out));
        });
    });
}

#[test]
fn a_run_that_is_cancelled_takes_its_server_along() {
    cancelled(At::Use);
}

#[test]
fn a_run_that_is_cancelled_before_its_server_is_ready_leaves_another_run_alone() {
    beside_another_run(|| cancelled(At::Ready));
}

#[test]
fn a_run_that_does_not_answer_is_cancelled_too() {
    cancelled(At::Frozen);
}

#[test]
fn a_gate_that_does_not_answer_is_cancelled_and_leaves_another_run_alone() {
    beside_another_run(|| cancelled(At::FrozenGate));
}
