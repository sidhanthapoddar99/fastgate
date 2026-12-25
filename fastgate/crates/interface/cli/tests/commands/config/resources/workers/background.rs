//! A service whose program stays in the background: it lives for one run and ends with it.
use super::service::copies;
use super::*;

const SERVICE: &str = "env: { EVENTS: 'ROOT' }
services:
  server:
    request: { PLACE: folder }
    run:
      - { run: [sh, web.sh, serve], background: true }
      - [sh, web.sh, told]
    ready: [sh, web.sh, ready]
    export: [SERVICE_PID, PLACE]
";
/// The server has a helper that is no child of it any more, and both only wait.
const SCRIPT: &str = r#"set -eu
case "$1" in
serve)
    (sleep 600 & echo "$!" > "$PLACE/helper")
    echo "$$" > "$PLACE/new"
    mv "$PLACE/new" "$PLACE/pid"
    exec sleep 600
    ;;
told)
    while test ! -f "$PLACE/pid"; do sleep 0.02; done
    echo "SERVICE_PID=$(cat "$PLACE/pid")" >> "$FASTGATE_ENV"
    echo "start $(cat "$PLACE/pid") $(cat "$PLACE/helper") $PLACE" >> "$EVENTS/log"
    ;;
ready) kill -0 "$SERVICE_PID" ;;
esac
"#;
const CLIENT: &str = r#"set -eu
kill -0 "$SERVICE_PID" "$(cat "$PLACE/helper")"
echo "test $1 $SERVICE_PID" >> "$LOG/log"
"#;
const CHECKS: &str = "\
paths: [client.sh]
custom:
  a:
    type: test
    run: [sh, client.sh, a]
    env: { LOG: 'ROOT' }
    reads: [client.sh]
    resources: [web.server]
  b:
    type: test
    run: [sh, client.sh, b]
    env: { LOG: 'ROOT' }
    reads: [client.sh]
    resources: [web.server]
";
const BOTH: &[&str] = &["run", "api.a", "api.b", "--json"];
/// Under such a cap, one worker runs all checks, one after another.
const ONE_WORKER: &[&str] = &["--write-cap", "1073741824"];

/// Two checks that use one server.
pub(super) fn served(check: impl FnOnce(&Project, &Path, Env)) {
    let files = [
        (".fastgate/resources/web.yaml", SERVICE),
        (".fastgate/boundaries/api.yaml", CHECKS),
        ("web.sh", SCRIPT),
        ("client.sh", CLIENT),
    ];
    with_files(&files, check);
}

/// The two processes of each server that started, and its folder.
pub(super) fn servers(state: &Path) -> Vec<Vec<PathBuf>> {
    let of = |line: &String| {
        let words: Vec<_> = line.splitn(3, ' ').collect();
        let proc = Path::new("/proc");
        vec![proc.join(words[0]), proc.join(words[1]), words[2].into()]
    };
    said(state, "start").iter().map(of).collect()
}

#[track_caller]
pub(super) fn gone(server: &[PathBuf]) {
    let left: Vec<_> = server.iter().filter(|path| path.exists()).collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn every_check_of_a_run_has_the_same_server_and_it_ends_after_the_last() {
    served(|p, state, env| {
        passed(p, BOTH, env);
        let [server] = &servers(state)[..] else {
            panic!("one server for both");
        };
        let used = said(state, "test");
        let pid = server[0].file_name().unwrap().to_str().unwrap();
        assert!(used.len() == 2 && used.iter().all(|line| line.ends_with(pid)));
        gone(server);
        assert_eq!(kept(p, env), 0);

        common::assert_reused(&passed(p, BOTH, env), &["api.a", "api.b"]);
        assert_eq!(servers(state).len(), 1, "a pass starts nothing");
        // One after another too, and its helper lives on between them.
        passed(p, &[BOTH, &["--no-cache"], ONE_WORKER].concat(), env);
        assert_eq!(servers(state).len(), 2, "another run has its own");
        assert_eq!(said(state, "test").len(), 4);
        gone(&servers(state)[1]);
    });
}

/// Kills the server once `ROOT/kills` is there, and then ends with `END`.
const KILLER: &str = r#"set -eu
echo "test $1 $SERVICE_PID" >> "$LOG/log"
test -f "$LOG/kills" || exit 0
python3 -c '
import os, select, signal
try:
    server = os.pidfd_open(int(os.environ["SERVICE_PID"]))
    signal.pidfd_send_signal(server, signal.SIGKILL)
    assert select.select([server], [], [], 5)[0]
except ProcessLookupError:
    pass
'
END
"#;

/// The run cannot say what a check relied on, also not of one that ended well. So it ends the older
/// pass of each one that began.
#[test]
fn a_server_that_died_ends_the_pass_of_every_check_that_used_it() {
    let (one, two) = (&["api.a"][..], &["api.a", "api.b"][..]);
    for (names, end, more) in [
        (one, "exit 1", &["--no-cache"][..]),
        (one, "exit 1", &["--cache-shadow"]),
        (one, "sleep 60", &["--no-cache"]),
        (two, "exit 0", &["--no-cache"]),
        (two, "sleep 60", &["--no-cache"]),
        (two, "exit 0", &["--no-cache", ONE_WORKER[0], ONE_WORKER[1]]),
    ] {
        ends_the_passes(names, end, more);
    }
}

fn ends_the_passes(names: &[&str], end: &str, more: &[&str]) {
    let what = format!("{names:?} {end} {more:?}");
    served(|p, state, env| {
        common::write(p.dir.path(), "client.sh", &KILLER.replace("END", end));
        common::commit(p.dir.path(), "a check that can kill its server");
        let all = [&["run", "--json", "--no-fail-fast"], names].concat();
        passed(p, &all, env);
        let first = said(state, "test").len();
        mark(state, "kills");
        let (red, out) = p.json(&[&all[..], more].concat(), env);
        // Without a red check, only the loss is told.
        let codes = if end == "exit 1" { 1..=3 } else { 3..=3 };
        let code = out.status.code().unwrap_or_default();
        assert!(codes.contains(&code), "{what}: {code} {red:#}");
        let told = red["diagnostics"].to_string();
        let lost = ["background resource", "a shared service exited"];
        let lost = lost.iter().any(|words| told.contains(words));
        assert!(lost, "{what}: {told}");
        for server in servers(state) {
            gone(&server);
        }
        let began = said(state, "test").split_off(first);
        assert!(!began.is_empty(), "{what}: {red:#}");

        unmark(state, "kills");
        let again = passed(p, &all, env);
        for name in names {
            let word = name.trim_start_matches("api.");
            if began.iter().any(|line| line.starts_with(word)) {
                let reused = &common::target(&again, name)["reused"];
                assert!(reused.is_null(), "{what}: {name}: {again:#}");
            }
        }
    });
}

/// Nobody waits for the end of a check whose server is gone.
#[test]
fn a_check_stops_when_its_server_dies() {
    served(|p, state, env| {
        let client = KILLER.replace("END", "sleep 60\necho 'survived it' >> \"$LOG/log\"");
        common::write(p.dir.path(), "client.sh", &client);
        common::commit(p.dir.path(), "a check that goes on");
        mark(state, "kills");
        for more in [&["--no-cache"][..], ONE_WORKER] {
            let began = std::time::Instant::now();
            failed(p, &[BOTH, more].concat(), env);
            assert!(
                began.elapsed().as_secs() < 55,
                "{more:?}: it ran to its end"
            );
        }
        assert_eq!(said(state, "survived"), Vec::<String>::new());
    });
}

/// The next check would have a server that its own key says nothing of.
#[test]
fn a_file_of_the_server_that_changes_between_two_checks_ends_its_use() {
    served(|p, state, env| {
        let changes = "echo '# changed' >> web.sh\n";
        common::write(p.dir.path(), "client.sh", &format!("{CLIENT}{changes}"));
        common::commit(p.dir.path(), "a check that edits the service");
        let doc = failed(p, &[BOTH, ONE_WORKER].concat(), env);
        let told = doc["diagnostics"].to_string();
        assert!(told.contains("generation changed"), "{told}");
        assert_eq!(said(state, "test").len(), 1, "{doc:#}");
    });
}

#[test]
fn a_server_that_dies_before_it_is_ready_serves_nobody() {
    served(|p, state, env| {
        let dies = "ready) kill -KILL \"$SERVICE_PID\"; sleep 30 ;;";
        edit(p, "web.sh", "ready) kill -0 \"$SERVICE_PID\" ;;", dies);
        let doc = failed(p, BOTH, env);
        let told = doc["diagnostics"].to_string();
        assert!(told.contains("exited early"), "{told}");
        assert_eq!(said(state, "test"), Vec::<String>::new());
        gone(&servers(state)[0]);
    });
}

#[test]
fn a_server_that_never_stops_printing_still_serves() {
    served(|p, _, env| {
        edit(p, "web.sh", "    exec sleep 600", "    exec yes");
        passed(p, BOTH, env);
    });
}

/// What the kept service gave is given back all the same, and nothing of it is kept as a pass.
#[test]
fn the_loss_of_a_server_still_ends_the_copy_of_the_service_beside_it() {
    const BESIDE: &str = "\
paths: [client.sh]
custom:
  both:
    type: test
    run: [sh, -c, 'kill -KILL \"$SERVICE_PID\"; sleep 30']
    reads: []
    resources: [web.server, database.fake: { refresh: true }]
";
    let files = [
        (".fastgate/resources/web.yaml", SERVICE),
        ("web.sh", SCRIPT),
    ];
    super::service::project(BESIDE, &files, |p, state, env| {
        let doc = failed(p, &["run", "api.both", "--json"], env);
        assert_eq!(copies(state), Vec::<String>::new(), "{doc:#}");
        assert_eq!(said(state, "made"), said(state, "drop"), "{doc:#}");
        assert_eq!(said(state, "made").len(), 1, "{doc:#}");
        passed(p, GC, env);
        assert_eq!(said(state, "remove"), service_names(state));
    });
}

/// The names of the kept services that started.
fn service_names(state: &Path) -> Vec<String> {
    let started = said(state, "start").into_iter();
    let names = started.filter(|line| line.starts_with("fastgate-"));
    names
        .map(|line| line.split(' ').next().unwrap().to_owned())
        .collect()
}

/// A group asking a `background: true` service for fresh copies is refused when config is read.
#[test]
fn a_group_asking_for_refresh_on_a_background_service_is_refused_at_check() {
    let p = common::Sample::with_config(&[
        (
            "resources/web.yaml",
            "services:\n  server:\n    run:\n      - { run: ['true'], background: true }\n    ready: ['true']\n    refresh:\n      run: ['true']\n",
        ),
        (
            "boundaries/api.yaml",
            "paths: ['**']\ncustom:\n  a: { type: test, run: ['true'], reads: [], resources: [web.server: { refresh: true }] }\n",
        ),
    ]);
    for args in [&["check", "--json"][..], &["run", "--json", "api.a"][..]] {
        let out = p.kept_command().args(args).output().expect("run fastgate");
        let (doc, exit) = common::document(&out);
        assert_eq!(exit, 2, "{args:?}: {doc:#}");
        let text = doc.to_string();
        assert!(text.contains("FG2013"), "{args:?}: {doc:#}");
        assert!(text.contains("background: true"), "{args:?}: {doc:#}");
        assert!(text.contains("`run` and `cleanup`"), "{args:?}: {doc:#}");
    }
}
