//! How long a service and its copies live, over several runs and after a crash.
use super::*;
use std::process::{Command, Stdio};

/// A fastgate that the test can end at any time. Its own tests outlive it for a moment, so their
/// marks lie apart from those of the next run.
pub(super) fn apart(p: &Project, env: &[(&str, &str)], args: &[&str]) -> Command {
    let runtime = Path::new(env[1].1);
    let mut command = common::fixture::command_in(p.dir.path(), p.home.path(), runtime);
    // Its home is the one of the other runs, below `HOME`.
    command.env_remove("FASTGATE_HOME");
    command.envs(env.iter().copied()).env("MARKS", "-killed");
    command.args(args);
    command.stdout(Stdio::null()).stderr(Stdio::null());
    command
}

/// Starts `command` and kills it as soon as `when` holds.
#[track_caller]
pub(super) fn kill_when(command: &mut Command, what: &str, when: impl FnMut() -> bool) {
    let mut child = command.spawn().unwrap();
    common::busy::until_beside(&mut child, what, when);
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn worktrees_share_a_service_until_a_file_of_it_differs() {
    fixture(|p, state, env| {
        let tmp = tempfile::tempdir().unwrap();
        let other = tmp.path().join("peer");
        p.git(&["worktree", "add", "-q", "--detach", other.to_str().unwrap()]);
        let args = ["run", "api.a", "api.whole", "--no-cache", "--json"];
        let both = || {
            std::thread::scope(|scope| {
                let left = scope.spawn(|| p.run(&args, env));
                let right = common::fastgate(&other, p.home.path(), &args, env);
                for out in [left.join().unwrap(), right] {
                    assert!(
                        out.status.success(),
                        "{}",
                        String::from_utf8_lossy(&out.stdout)
                    );
                }
            });
        };
        // The client also counts that no more than `at-once` tests of both runs use it.
        both();
        assert_eq!(said(state, "start").len(), 1, "one service for both");
        fs::write(other.join("seed.txt"), "data of the peer\n").unwrap();
        both();
        assert_eq!(said(state, "start").len(), 2, "each has its own");
        assert_eq!(
            said(state, "remove").len(),
            0,
            "neither took the other's away"
        );
        assert_eq!(copies(state), Vec::<String>::new());
    });
}

#[test]
fn a_killed_run_leaves_a_service_that_works_and_copies_that_the_next_run_ends() {
    fixture(|p, state, env| {
        let hold = state.join("hold");
        fs::write(&hold, "").unwrap();
        let busy = state.join("busy-killed");
        let run = &mut apart(p, env, &["run", "api.a"]);
        kill_when(run, "a test began", || busy.exists());
        assert!(!copies(state).is_empty(), "the killed run left copies");

        fs::remove_file(&hold).unwrap();
        let (doc, out) = p.json(&["run", "api.b", "--json"], env);
        assert!(out.status.success(), "{doc:#} {}", stderr(&out));
        assert_eq!(copies(state), Vec::<String>::new());
        assert_eq!(said(state, "start").len(), 1, "the same service");
        p.run(&["resources", "gc"], env);
        assert_eq!(said(state, "remove").len(), 1);
    });
}

/// On a server that is full, no copy can be ended by itself. The server still can.
#[test]
fn a_service_ends_though_no_copy_of_it_can() {
    fixture(|p, state, env| {
        fs::write(state.join("full"), "").unwrap();
        let (doc, out) = p.json(&["run", "api.a", "--json"], env);
        assert_eq!(out.status.code(), Some(3), "{doc:#}");
        assert!(!copies(state).is_empty());
        let (gc, out) = p.json(&["resources", "gc", "--json"], env);
        assert!(out.status.success(), "{gc:#}");
        assert_eq!(said(state, "remove").len(), 1);
        let (left, _) = p.json(&["resources", "status", "--json"], env);
        assert_eq!(left["resources"], serde_json::json!([]), "{left:#}");
        fs::remove_file(state.join("full")).unwrap();
        let (doc, out) = p.json(&["run", "api.a", "--json"], env);
        assert!(out.status.success(), "{doc:#}");
    });
}

const STACK: &str = r#"env: { EVENTS: 'ROOT' }
services:
  base:
    request: { BASE_NAME: name }
    run: [sh, stack.sh, base]
    cleanup: [sh, stack.sh, end, '{BASE_NAME}']
    export: [BASE_NAME]
  top:
    depends-on: [base]
    args: { size: small }
    request: { TOP_NAME: name }
    run: [sh, stack.sh, top, '{size}']
    cleanup: [sh, stack.sh, end, '{TOP_NAME}']
    export: [TOP_NAME, SIZE]
  live:
    request: { LIVE_NAME: name }
    run:
      - { run: [sh, stack.sh, stay], background: true }
    ready: [test, -f, 'ROOT/{LIVE_NAME}']
    export: [LIVE_NAME]
"#;

const STACK_SCRIPT: &str = r#"set -eu
case "$1" in
base) touch "$EVENTS/$BASE_NAME"; echo "base $BASE_NAME" >> "$EVENTS/log" ;;
top)
    test -f "$EVENTS/$BASE_NAME"
    touch "$EVENTS/$TOP_NAME"
    echo "SIZE=$2" >> "$FASTGATE_ENV"
    echo "top $2 $BASE_NAME" >> "$EVENTS/log"
    ;;
stay)
    touch "$EVENTS/$LIVE_NAME"
    echo "live $$" >> "$EVENTS/log"
    exec sleep 600
    ;;
look)
    test "$SIZE" = "$2"
    test -f "$FILE"
    test -z "${BASE_NAME-}"
    ;;
end)
    test -f "$EVENTS/$2" || exit 0
    rm "$EVENTS/$2"
    echo "end $2" >> "$EVENTS/log"
    ;;
esac
"#;

#[test]
fn a_service_starts_after_what_it_needs_and_other_args_make_another_one() {
    const BOUNDARY: &str = "\
paths: ['**']
custom:
  plain:
    type: test
    run: [sh, stack.sh, look, small]
    env: { FILE: 'ROOT/{TOP_NAME}' }
    reads: []
    resources: [stack.top]
  large:
    type: test
    run: [sh, stack.sh, look, large]
    env: { FILE: 'ROOT/{LIVE_NAME}' }
    reads: []
    resources: [stack.top: { args: { size: large } }, stack.live]
";
    project(BOUNDARY, &[("stack.sh", STACK_SCRIPT)], |p, state, env| {
        let stack = STACK.replace("ROOT", state.to_str().unwrap());
        common::write(p.dir.path(), ".fastgate/resources/stack.yaml", &stack);
        common::commit(p.dir.path(), "services that need one another");
        let (doc, out) = p.json(&["run", "api.plain", "api.large", "--json"], env);
        assert!(out.status.success(), "{doc:#} {}", stderr(&out));
        let base = said(state, "base");
        assert_eq!(base.len(), 1, "both use the same one below");
        let mut tops = said(state, "top");
        tops.sort();
        let want = ["large", "small"].map(|size| format!("{size} {}", base[0]));
        assert_eq!(tops, want);
        // A program in the background ends with its run.
        let live = said(state, "live");
        assert!(!Path::new("/proc").join(&live[0]).exists());

        let out = p.run(&["resources", "gc"], env);
        assert!(out.status.success(), "{}", stderr(&out));
        let ends = said(state, "end");
        assert_eq!(ends.len(), 3, "{ends:?}");
        assert_eq!(ends[2], base[0], "what others need ends last");
    });
}
