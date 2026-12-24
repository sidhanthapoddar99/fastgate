//! A command can request one private copy per process it starts.
use super::*;

const BATCH: &str = r#"inputs: []
copies: 3
start:
  - run: [sh, .fastgate/resources/scripts/acquire.sh]
    env:
      STATE: 'ROOT'
ready:
  - run: [python3, .fastgate/resources/scripts/publish.py]
stop:
  - run: [sh, .fastgate/resources/scripts/retire.sh]
    env:
      STATE: 'ROOT'
"#;
const BEGIN: &str = r#"set -eu
test -z "${FASTGATE_MANIFEST-}${DATABASE_URL-}"
test "$FASTGATE_COPIES" = 3
echo "$FASTGATE_ID $FASTGATE_OWNER_PID $FASTGATE_OWNER_BIRTH $FASTGATE_COPY $FASTGATE_COPIES" > "$FASTGATE_DIR/owner"
echo "start$FASTGATE_COPY" >> "$STATE/events"
test ! -e "$STATE/fail$FASTGATE_COPY"
printf 'MAIL_TOKEN=opaque-private-%s\nDATABASE_URL=endpoint-%s\nBATCH_ID=%s\nBATCH_PATH=%s\n' "$FASTGATE_COPY" "$FASTGATE_COPY" "$FASTGATE_ID" "$FASTGATE_DIR" > "$FASTGATE_ENV"
"#;

const READY: &str = r#"import json, os, pathlib
env = os.environ
i = int(env["FASTGATE_COPY"])
assert env["DATABASE_URL"] == "endpoint-%d" % i
assert int(env["FASTGATE_COPIES"]) == 3
if i < 2:
    assert "FASTGATE_MANIFEST" not in env
    raise SystemExit
path = pathlib.Path(env["FASTGATE_MANIFEST"])
assert path.stat().st_mode & 0o777 == 0o400
copies = json.loads(path.read_text())
assert len(copies) == 3 and len(set(c["BATCH_ID"] for c in copies)) == 3
assert len(set(c["BATCH_PATH"] for c in copies)) == 3
for j,c in enumerate(copies):
    assert c["DATABASE_URL"] == "endpoint-%d" % j
    assert (pathlib.Path(c["BATCH_PATH"]) / "owner").read_text().startswith(c["BATCH_ID"])
pathlib.Path(env["FASTGATE_ENV"]).write_text("DATABASE_URL=" + ",".join(c["DATABASE_URL"] for c in copies) + "\nWORKER_TOKENS=" + ",".join(c["MAIL_TOKEN"] for c in copies) + "\n")
"#;
const END: &str = r#"set -eu
test -f "$FASTGATE_DIR/owner" || exit 0
test -z "${FASTGATE_MANIFEST-}${DATABASE_URL-}"
test "$FASTGATE_COPIES" = 3
test "$(cat "$FASTGATE_DIR/owner")" = "$FASTGATE_ID $FASTGATE_OWNER_PID $FASTGATE_OWNER_BIRTH $FASTGATE_COPY $FASTGATE_COPIES"
test ! -e "$STATE/blocked$FASTGATE_COPY"
echo "stop$FASTGATE_COPY" >> "$STATE/events"
rm "$FASTGATE_DIR/owner"
"#;
const TEST: &str = r#"set -eu
test "$DATABASE_URL" = endpoint-0,endpoint-1,endpoint-2
test -z "${FASTGATE_MANIFEST-}${FASTGATE_COPY-}${BATCH_ID-}${BATCH_PATH-}"
test -z "${MAIL_TOKEN-}"
IFS=,
for value in $WORKER_TOKENS; do echo "worker reports $value"; done
echo used >> "$LOG"
"#;
fn fixture(threads: u32, check: impl FnOnce(&Project, &Path, &Path, &[(&str, &str)])) {
    let parallel = threads > 1;
    let storage = tempfile::tempdir().unwrap();
    let root = storage.path();
    with_fixture(
        &BATCH.replace("ROOT", root.to_str().unwrap()),
        |p, log, env| {
            let dir = p.dir.path();
            for (file, text) in [
                ("acquire.sh", BEGIN),
                ("publish.py", READY),
                ("retire.sh", END),
            ] {
                common::write(dir, &format!(".fastgate/resources/scripts/{file}"), text);
            }
            common::write(dir, "client.sh", TEST);
            let file = dir.join(".fastgate/boundaries/api.toml");
            fs::write(
                &file,
                fs::read_to_string(&file)
                    .unwrap()
                    .replace("[target.a]", &format!("[target.a]\nparallel={parallel}")),
            )
            .unwrap();
            common::commit(dir, "private copies");
            check(p, root, log, env)
        },
    );
}

const RUN: &[&str] = &["run", "a", "--json"];

#[test]
fn private_copies_publish_once_in_order_and_retire_in_reverse() {
    fixture(3, |p, root, log, env| {
        let (doc, out) = p.json(RUN, env);
        assert!(out.status.success(), "{doc}");
        let saved = fs::read_to_string(doc["targets"][0]["log"].as_str().unwrap()).unwrap();
        assert_eq!(saved.matches("worker reports").count(), 3, "{saved}");
        for text in [doc.to_string(), saved] {
            assert!(
                !text.contains("opaque-private-") && !text.contains("endpoint-0"),
                "{text}"
            );
        }
        assert_eq!(
            fs::read_to_string(root.join("events")).unwrap(),
            "start0\nstart1\nstart2\nstop2\nstop1\nstop0\n"
        );
        common::assert_reused(&p.json(RUN, env).0, &["a"]);
        assert_eq!(fs::read_to_string(log).unwrap(), "used\n");
    });
}

#[test]
fn partial_copy_failure_unwinds_all_attempts_and_never_starts_a_test() {
    fixture(3, |p, root, log, env| {
        fs::write(root.join("fail1"), "").unwrap();
        let (doc, out) = p.json(RUN, env);
        assert!(!out.status.success() && !log.exists(), "{doc}");
        assert_eq!(
            fs::read_to_string(root.join("events")).unwrap_or_default(),
            "start0\nstart1\nstop1\nstop0\n",
            "{doc}"
        );
    });
}

/// The three copies are for processes, which run on one thread too.
#[test]
fn copies_ask_for_no_thread_each() {
    fixture(3, |p, root, log, env| {
        common::write(p.dir.path(), "fastgate.toml", "[machine]\ncpu='1'\n");
        let (doc, out) = p.json(RUN, env);
        assert!(out.status.success(), "{doc}");
        assert_eq!(doc["admission"]["threads"], 1, "{doc}");
        let events = fs::read_to_string(root.join("events")).unwrap();
        assert_eq!(events.matches("start").count(), 3, "{events}");
        assert_eq!(fs::read_to_string(log).unwrap(), "used\n");
    });
}

#[test]
fn copy_recovery_keeps_the_recorded_index_and_owner() {
    fixture(3, |p, root, log, env| {
        fs::write(root.join("blocked1"), "").unwrap();
        let (doc, out) = p.json(RUN, env);
        assert!(!out.status.success() && log.exists(), "{doc}");
        fs::remove_file(root.join("blocked1")).unwrap();
        let (gc, out) = p.json(&["resources", "gc", "--json"], env);
        assert!(out.status.success(), "{gc}");
        assert_eq!(
            fs::read_to_string(root.join("events")).unwrap(),
            "start0\nstart1\nstart2\nstop2\nstop0\nstop1\n"
        );
        assert!(p.run(RUN, env).status.success());
        assert_eq!(fs::read_to_string(log).unwrap(), "used\nused\n");
    });
}

#[test]
fn cancelling_the_final_ready_command_removes_the_manifest_and_all_copies() {
    use std::io::{BufRead, Read};
    fixture(3, |p, root, log, env| {
        let notice = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = notice.local_addr().unwrap().port();
        let code = format!(
            r#"{READY}
import socket
s=socket.create_connection(('127.0.0.1',{port}),30)
s.sendall(os.fsencode(path)+b'\n')
try: assert s.recv(1)
except TimeoutError:
    s.sendall(b"timeout")
    raise
"#
        );
        common::write(
            p.dir.path(),
            ".fastgate/resources/scripts/publish.py",
            &code,
        );
        common::commit(p.dir.path(), "hold final handoff");
        std::thread::scope(|scope| {
            let run = scope.spawn(|| cancellation::launch(p, &notice, env, false));
            let (mut conn, _) = notice.accept().unwrap();
            let mut path = String::new();
            std::io::BufReader::new(&conn).read_line(&mut path).unwrap();
            let manifest = Path::new(path.trim_end());
            assert!(manifest.is_file());
            cancellation::cancel(p, env);
            conn.set_read_timeout(Some(std::time::Duration::from_secs(15)))
                .unwrap();
            assert_eq!(
                conn.read(&mut [0u8; 1]).unwrap(),
                0,
                "ready helper timed out"
            );
            let out = run.join().unwrap();
            assert!(!out.status.success() && !manifest.exists() && !log.exists());
            assert_eq!(
                fs::read_to_string(root.join("events")).unwrap(),
                "start0\nstart1\nstart2\nstop2\nstop1\nstop0\n"
            );
        })
    });
}

#[test]
fn a_dead_worker_leaves_all_copies_for_reverse_recovery() {
    fixture(3, |p, root, log, env| {
        kill_and_recover_three(p, root, log, env, env);
    });
}

fn kill_and_recover_three(
    p: &Project,
    root: &Path,
    log: &Path,
    launch: &[(&str, &str)],
    recovery: &[(&str, &str)],
) {
    let code = format!(
        r#"{READY}
import signal
owner=int(env["FASTGATE_OWNER_PID"])
assert owner == os.getppid()
assert os.readlink("/proc/%d/exe" % owner) == "{}"
pathlib.Path("{}/crash").write_text(str(path))
os.kill(owner, signal.SIGKILL)
"#,
        env!("CARGO_BIN_EXE_fastgate"),
        root.display()
    );
    common::write(
        p.dir.path(),
        ".fastgate/resources/scripts/publish.py",
        &code,
    );
    common::commit(p.dir.path(), "worker death during final ready");
    // The starter attempts immediate recovery. Keep each copy pending
    // until a separate collector arrives with its own queue settings.
    let blocked = [0, 1, 2].map(|i| root.join(format!("blocked{i}")));
    for marker in &blocked {
        fs::write(marker, "").unwrap();
    }
    let out = p.run(RUN, launch);
    assert!(!out.status.success() && !log.exists(), "{}", stderr(&out));
    let path = fs::read_to_string(root.join("crash"))
        .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stdout)));
    assert_eq!(
        fs::read_to_string(root.join("events")).unwrap(),
        "start0\nstart1\nstart2\n"
    );
    for marker in blocked {
        fs::remove_file(marker).unwrap();
    }
    let (gc, out) = p.json(&["resources", "gc", "--json"], recovery);
    assert!(out.status.success() && !Path::new(&path).exists(), "{gc}");
    assert_eq!(
        fs::read_to_string(root.join("events")).unwrap(),
        "start0\nstart1\nstart2\nstop2\nstop1\nstop0\n"
    );
}

#[test]
fn only_the_final_exports_escape_and_a_changed_count_replaces_the_pass() {
    let recipe = r#"inputs: []
copies: 2
start:
  - run: [sh, -c, 'echo PRIVATE=$FASTGATE_COPY > "$FASTGATE_ENV"']
ready:
  - run: [sh, -c, 'if test -n "$FASTGATE_MANIFEST"; then echo COUNT=$FASTGATE_COPIES > "$FASTGATE_ENV"; fi']
stop: []
"#;
    with_fixture(recipe, |p, log, env| {
        let root = p.dir.path();
        let file = root.join(".fastgate/boundaries/api.toml");
        fs::write(
            &file,
            fs::read_to_string(&file)
                .unwrap()
                .replace("[target.a]", "[target.a]\nparallel=true"),
        )
        .unwrap();
        common::write(
            root,
            "client.sh",
            r#"test -z "$PRIVATE" && echo "$COUNT" >> "$LOG""#,
        );
        common::commit(root, "ordered private batch");
        let (doc, out) = p.json(RUN, env);
        assert!(out.status.success(), "{doc}");
        common::assert_reused(&p.json(RUN, env).0, &["a"]);
        common::write(
            root,
            ".fastgate/resources/team/web.yaml",
            &recipe.replace("copies: 2", "copies: 3"),
        );
        common::commit(root, "one more copy");
        let (doc, out) = p.json(RUN, env);
        assert!(out.status.success(), "{doc}");
        assert_eq!(fs::read_to_string(log).unwrap(), "2\n3\n");
    });
}

#[test]
fn serial_batches_continue_after_a_failed_start_only_if_cleanup_succeeded() {
    for stranded in [false, true] {
        fixture(3, |p, root, log, env| {
            let dir = p.dir.path();
            let api = dir.join(".fastgate/boundaries/api.toml");
            fs::write(
                &api,
                fs::read_to_string(&api)
                    .unwrap()
                    .replace("[target.b]", "[target.b]\nparallel=true")
                    .replace("['web']", "['shared','web']"),
            )
            .unwrap();
            common::write(
                dir,
                ".fastgate/resources/shared.yaml",
                "inputs: []\nshare: run\nstart: [{run: ['true']}]\nstop: [{run: ['true']}]\n",
            );
            let once = BEGIN.replace(r#"test ! -e "$STATE/fail$FASTGATE_COPY""#, r#"if test "$FASTGATE_COPY" = 1 && test ! -f "$STATE/failed"; then touch "$STATE/failed"; exit 1; fi"#);
            common::write(dir, ".fastgate/resources/scripts/acquire.sh", &once);
            common::commit(dir, "two serial copy batches");
            if stranded {
                fs::write(root.join("blocked1"), "").unwrap();
            }
            let (doc, out) = p.json(
                &[
                    "run",
                    "a",
                    "b",
                    "--write-cap",
                    "1073741824",
                    "--no-fail-fast",
                    "--json",
                ],
                env,
            );
            assert!(!out.status.success(), "{doc}");
            let events =
                fs::read_to_string(root.join("events")).unwrap_or_else(|_| panic!("{doc}"));
            if stranded {
                fs::remove_file(root.join("blocked1")).unwrap();
                assert!(p.run(&["resources", "gc", "--json"], env).status.success());
                assert_eq!(events, "start0\nstart1\nstop0\n", "{doc}");
                assert!(!log.exists());
            } else {
                assert_eq!(
                    events,
                    "start0\nstart1\nstop1\nstop0\nstart0\nstart1\nstart2\nstop2\nstop1\nstop0\n",
                    "{doc}"
                );
                assert_eq!(fs::read_to_string(log).unwrap(), "used\n");
            }
        });
    }
}

mod pytest;
