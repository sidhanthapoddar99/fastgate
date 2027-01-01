//! Who ends what a run could not end, and that two never do it at once.
use super::super::workers::{Barrier, go_on, mark, unmark};
use super::*;

const COPIED: &str = ".fastgate/resources/pair.yaml";
/// Each copy writes its name, and only its own cleanup gets it.
const PAIR: &str = "\
env: { STORE: 'ROOT' }
services:
  first:
    run: ['true']
    refresh: { run: [sh, copy.sh, first], cleanup: [sh, end.sh] }
    cleanup: ['true']
  second:
    run: ['true']
    refresh: { run: [sh, copy.sh, second], cleanup: [sh, end.sh] }
    cleanup: ['true']
";
const OTHER_SERVICE: &str = "services: { other: { run: ['true'], cleanup: ['true'] } }\n";
const CHECKS: &str = "\
paths: [client.sh]
custom:
  leaf:
    type: test
    run: [sh, -c, 'echo test >> \"$LOG/events\"']
    env: { LOG: 'ROOT' }
    reads: []
    resources: [pair.first: { refresh: true }, pair.second: { refresh: true }]
  other:
    type: test
    run: ['true']
    reads: []
    resources: [other]
";
const COPY: &str = r#"set -eu
echo "COPY=$1" > "$FASTGATE_ENV"
echo "make $1" >> "$STORE/events"
test "$1" = first || test ! -f "$STORE/partial"
"#;
/// The second one waits while `ROOT/held` is there.
const END: &str = r#"set -eu
echo "$COPY" >> "$STORE/attempts"
test ! -f "$STORE/blocked"
if test "$COPY" = second && test -f "$STORE/held"; then sh wait.sh; fi
echo "end $COPY" >> "$STORE/events"
"#;
const OTHER_GROUP: &[&str] = &["run", "api.other", "--no-cache", "--json"];

/// A group that has two services fresh, and another group beside it.
fn pair(check: impl FnOnce(&Project, &Path, Env)) {
    let files = [
        (COPIED, PAIR),
        (".fastgate/resources/other.yaml", OTHER_SERVICE),
        (".fastgate/boundaries/api.yaml", CHECKS),
        ("copy.sh", COPY),
        ("end.sh", END),
        ("wait.sh", "true\n"),
        ("client.sh", ""),
    ];
    with_files(&files, check);
}

#[test]
fn a_copy_that_was_made_halfway_ends_before_the_one_that_was_made_first() {
    pair(|p, state, env| {
        mark(state, "partial");
        failed(p, RUN, env);
        let order = "make first\nmake second\nend second\nend first\n";
        assert_eq!(events(state), order);
    });
}

/// The run itself tries it a second time at its end. Later runs leave it to `resources gc`.
#[test]
fn a_copy_that_did_not_end_is_tried_once_more_and_keeps_no_other_group_waiting() {
    pair(|p, state, env| {
        mark(state, "blocked");
        failed(p, RUN, env);
        for _ in 0..2 {
            passed(p, OTHER_GROUP, env);
        }
        let attempts = fs::read_to_string(state.join("attempts")).unwrap();
        assert_eq!(attempts, "second\nfirst\n".repeat(2));
        unmark(state, "blocked");
        passed(p, GC, env);
        assert!(events(state).ends_with("test\nend second\nend first\n"));
        assert_eq!(workers::kept(p, env), 0);
    });
}

/// A cleanup gives space back, so the limit that holds up a run does not hold it up.
#[test]
fn a_collection_ends_what_a_run_left_on_a_full_disk() {
    pair(|p, state, env| {
        mark(state, "blocked");
        failed(p, RUN, env);
        unmark(state, "blocked");
        let settings = format!(
            "resources:\n  container-memory: {}\nreserve:\n  disk-floor: 3%\n",
            workers::LIGHT_SERVICE
        );
        common::write(p.home.path(), ".fastgate/fastgate.yaml", &settings);
        let left = state.join("left");
        fs::write(&left, "1048576").unwrap();
        let env = [env, &[("FG_TEST_DISK_LEFT", left.to_str().unwrap())]].concat();
        let refused = failed(p, OTHER_GROUP, &env)["diagnostics"].to_string();
        assert!(refused.contains("FG8041"), "{refused}");
        passed(p, GC, &env);
        assert!(events(state).ends_with("end second\nend first\n"));
        assert_eq!(workers::kept(p, &env), 0);
    });
}

#[test]
fn two_collections_at_once_keep_the_order_of_the_copies_of_a_run() {
    pair(|p, state, env| {
        let barrier = Barrier::new();
        edit(p, "wait.sh", "true\n", &format!("{}\n", barrier.line));
        mark(state, "blocked");
        failed(p, RUN, env);
        unmark(state, "blocked");
        mark(state, "held");
        let before = events(state);
        std::thread::scope(|scope| {
            let first = scope.spawn(|| barrier.beside(|| p.json(GC, env)));
            let held = barrier.reached();
            let _second = p.json(GC, env);
            let meanwhile = events(state);
            go_on(held);
            let (doc, out) = first.join().unwrap();
            assert!(out.status.success(), "{doc:#}");
            assert_eq!(meanwhile, before, "nobody passed the one that waits");
        });
        let after = format!("{before}end second\nend first\n");
        assert_eq!(events(state), after);
    });
}

/// `detach` leaves a process that no group holds, which keeps `ROOT/lock` until its peer goes.
const HELPER: &str = r#"import fcntl, os, socket
from pathlib import Path
state = Path(os.environ['STORE'])
def detach():
    os.closerange(3, 65536)
    if os.fork():
        os.wait()
        raise SystemExit(1)
    os.setsid()
    lock = (state / 'lock').open('w')
    fcntl.flock(lock, fcntl.LOCK_EX)
    peer = socket.create_connection(('127.0.0.1', PORT), 30)
    peer.settimeout(None)
    peer.sendall(b'x')
    peer.recv(1)
    raise SystemExit(1)
def alone():
    with (state / 'lock').open() as lock:
        try:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            (state / 'overlap').touch()
            raise SystemExit(1)
def once(name):
    there = (state / name).exists()
    (state / name).touch()
    return not there
"#;

/// The script `HELPER`, which goes to `barrier`, and then does what `ends` says.
fn helper(p: &Project, barrier: &Barrier, ends: &str) {
    let helper = HELPER.replace("PORT", &barrier.port.to_string());
    common::write(p.dir.path(), "hold.py", &format!("{helper}{ends}"));
}

#[test]
fn a_killed_collection_leaves_no_helper_beside_the_next_one() {
    fixture(|p, state, env| {
        let barrier = Barrier::new();
        let ends = "\
if once('armed'):
    detach()
alone()
os.execl('/bin/sh', 'sh', 'stop-blue.sh')
";
        helper(p, &barrier, ends);
        let line = "[/usr/bin/python3, hold.py]\n    reads: ['stop-*.sh']";
        edit(p, FILE, CLEANUP, line);
        passed(p, RUN, env);
        let peer = barrier.kills(p, GC, env);
        let (doc, out) = p.json(GC, env);
        drop(peer);
        assert!(!state.join("overlap").exists(), "{doc:#}");
        assert!(out.status.success(), "{doc:#}");
        assert_eq!(events(state), "start\ntest\nstop\n");
    });
}

/// The run fails to end both copies, and somebody kills it while it tries the later one again.
#[test]
fn a_run_that_is_killed_while_it_ends_a_copy_leaves_the_order_to_the_next() {
    pair(|p, state, env| {
        let barrier = Barrier::new();
        let ends = "\
if os.environ['COPY'] == 'second':
    if once('tried'):
        raise SystemExit(1)
    if once('armed'):
        detach()
else:
    if not (state / 'armed').exists():
        raise SystemExit(1)
    alone()
with (state / 'events').open('a') as events:
    print('end', os.environ['COPY'], file=events)
";
        helper(p, &barrier, ends);
        let line = "cleanup: [/usr/bin/python3, hold.py]";
        edit(p, COPIED, "cleanup: [sh, end.sh]", line);
        let peer = barrier.kills(p, RUN, env);
        let (doc, out) = p.json(OTHER_GROUP, env);
        drop(peer);
        assert!(!state.join("overlap").exists(), "{doc:#}");
        assert!(out.status.success(), "{doc:#}");
        assert!(events(state).ends_with("test\nend second\nend first\n"));
        passed(p, GC, env);
    });
}
