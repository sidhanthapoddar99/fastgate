//! A run or a collection that ends in the middle of a service's own commands. Whoever comes next
//! ends what it left, also where half of that was gone already.
use super::super::warm::{GC, queue};
use super::lives::{apart, kill_when};
use super::place::kept;
use super::*;
use crate::common::{busy::until_beside, interrupt::interrupt_when};
use fastgate_base::test_wait::until;

/// The first call of a word that the test marks stays in the middle of its work until the test
/// takes the mark away, and then it fails.
const STALL: &str = r#"stall() {
    test -f "$EVENTS/stall-$1" && mkdir "$EVENTS/at-$1" 2>/dev/null || return 0
    say "stalled-$1 $2"
    while test -f "$EVENTS/stall-$1"; do sleep 0.05; done
    exit 1
}
"#;

/// Room for two runs at once.
pub(super) const ROOM: (&str, &str) = (fastgate_queue::TEST_MACHINE_ENV, "cpu=4 memory=16GiB");

/// Puts `more` before the first `line` of the project's file `name`.
pub(super) fn before(p: &Project, name: &str, line: &str, more: &str) {
    let text = fs::read_to_string(p.dir.path().join(name)).unwrap();
    assert!(text.contains(line), "{line}: {text}");
    let text = text.replacen(line, &format!("{more}{line}"), 1);
    common::write(p.dir.path(), name, &text);
    common::commit(p.dir.path(), "another script");
}

#[track_caller]
pub(super) fn green(p: &Project, args: &[&str], env: &[(&str, &str)]) {
    let (doc, out) = p.json(args, env);
    assert!(out.status.success(), "{doc:#} {}", stderr(&out));
}

/// A service whose command `word` stays in the middle of its work once.
fn stalling(word: &str, check: impl FnOnce(&Project, &Path, &[(&str, &str)])) {
    fixture(|p, state, env| {
        before(p, "service.sh", "case \"$1\" in", STALL);
        for (line, call) in [
            ("    cp seed.txt", "    stall start \"$DB_NAME\"\n"),
            (
                "    test ! -f \"$EVENTS/killed\"",
                "    stall drop \"${DATABASE_URL##*/}\"\n",
            ),
            (
                "    say \"remove $DB_NAME\"",
                "    stall remove \"$DB_NAME\"\n",
            ),
        ] {
            before(p, "service.sh", line, call);
        }
        fs::write(state.join(format!("stall-{word}")), "").unwrap();
        check(p, state, env);
    });
}

/// What the command `word` works on while it stays, or nothing before that.
fn stalled(state: &Path, word: &str) -> Vec<String> {
    said(state, &format!("stalled-{word}"))
}

/// Lets the command go that stayed. Its run is gone, so nobody hears that it fails.
fn let_go(state: &Path, word: &str) {
    fs::remove_file(state.join(format!("stall-{word}"))).unwrap();
}

/// How many runs the queue knows, with the services that it keeps.
fn known(env: &[(&str, &str)]) -> usize {
    let seen = queue(env).scan().unwrap();
    seen.leases.len() + seen.tickets.len()
}

#[test]
fn a_copy_whose_cleanup_was_cut_off_is_ended_once_more() {
    stalling("drop", |p, state, env| {
        let run = &mut apart(p, env, &["run", "api.a"]);
        kill_when(run, "a copy ends", || !stalled(state, "drop").is_empty());
        let_go(state, "drop");
        green(p, &["run", "api.b", "--json"], env);
        let (cut, ended) = (stalled(state, "drop"), said(state, "drop"));
        let twice = ended.iter().filter(|copy| **copy == cut[0]).count();
        assert_eq!((cut.len(), twice), (1, 2), "{cut:?} {ended:?}");
        assert_eq!(copies(state), Vec::<String>::new());
        assert_eq!(said(state, "start").len(), 1, "the same service");
    });
}

/// The data was gone when the first collection died, and only fastgate did not know it yet.
#[test]
fn a_service_whose_cleanup_was_cut_off_is_ended_once_more() {
    stalling("remove", |p, state, env| {
        green(p, &["run", "api.whole", "--json"], env);
        let collection = &mut apart(p, env, GC);
        kill_when(collection, "the service ends", || {
            !stalled(state, "remove").is_empty()
        });
        let_go(state, "remove");
        for _ in 0..2 {
            green(p, GC, env);
            assert_eq!(said(state, "remove"), stalled(state, "remove"));
            assert_eq!(kept(p, env), 0);
            assert!(queue(env).registered_services().unwrap().is_empty());
        }
    });
}

/// Both want the same service, and the run that makes it dies halfway.
#[test]
fn a_run_of_another_worktree_ends_a_half_made_service_and_makes_it_anew() {
    stalling("start", |p, state, env| {
        let tmp = tempfile::tempdir().unwrap();
        let other = tmp.path().join("peer");
        p.git(&["worktree", "add", "-q", "--detach", other.to_str().unwrap()]);
        let env = &[env, &[ROOM]].concat();
        let mut maker = apart(p, env, &["run", "api.a"]).spawn().unwrap();
        until_beside(&mut maker, "the service is half made", || {
            !stalled(state, "start").is_empty()
        });
        let alone = known(env);
        let out = std::thread::scope(|scope| {
            let args = ["run", "api.a", "--json"];
            let peer = scope.spawn(move || common::fastgate(&other, p.home.path(), &args, env));
            until("the other run is there", || {
                peer.is_finished() || known(env) > alone
            });
            maker.kill().unwrap();
            maker.wait().unwrap();
            let_go(state, "start");
            peer.join().unwrap()
        });
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{text} {}", stderr(&out));
        assert_eq!(said(state, "remove"), stalled(state, "start"));
        assert_eq!(said(state, "start").len(), 1, "one service came about");
        assert_eq!(said(state, "test").len(), 5);
        assert_eq!(copies(state), Vec::<String>::new());
    });
}

#[test]
fn a_collection_takes_nothing_from_a_run_that_uses_it() {
    fixture(|p, state, env| {
        let hold = state.join("hold");
        fs::write(&hold, "").unwrap();
        let env = &[env, &[ROOM]].concat();
        let (collection, ended, (doc, out)) = std::thread::scope(|scope| {
            let run = scope.spawn(|| p.json(&["run", "api.a", "--json"], env));
            let busy = state.join("busy");
            until("a test has a copy", || busy.exists() || run.is_finished());
            let collection = p.run(GC, env);
            let ended = [said(state, "drop"), said(state, "remove")].concat();
            fs::remove_file(&hold).unwrap();
            (collection, ended, run.join().unwrap())
        });
        let text = String::from_utf8_lossy(&collection.stdout);
        assert!(collection.status.success(), "{text}");
        assert_eq!(ended, Vec::<String>::new(), "{text}");
        assert!(out.status.success(), "{doc:#} {}", stderr(&out));
        // Nobody uses it any more, and what has ended does not end again.
        for _ in 0..2 {
            green(p, GC, env);
            assert_eq!(said(state, "remove").len(), 1);
        }
    });
}

#[test]
fn ctrl_c_ends_the_copies_and_keeps_the_service() {
    fixture(|p, state, env| {
        let hold = state.join("hold");
        fs::write(&hold, "").unwrap();
        let busy = state.join("busy-killed");
        let run = &mut apart(p, env, &["run", "api.a"]);
        let out = interrupt_when(run, || busy.exists());
        assert_eq!(out.status.code(), Some(130));
        assert_eq!(copies(state), Vec::<String>::new());
        assert_eq!(said(state, "remove"), Vec::<String>::new());
        fs::remove_file(&hold).unwrap();
        green(p, &["run", "api.a", "--json"], env);
        assert_eq!(said(state, "start").len(), 1, "the same service");
        assert_eq!(copies(state), Vec::<String>::new());
    });
}
