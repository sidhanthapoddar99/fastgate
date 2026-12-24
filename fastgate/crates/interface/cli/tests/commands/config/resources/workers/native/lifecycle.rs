//! A copy lives as long as its case and never as long as the next case.
use super::*;

#[test]
fn warm_cases_obey_the_generation_limit_and_keep_the_server() {
    let recipe = warm::SERVICE.replace("max-copies: 2", "max-copies: 1");
    warm::warm(&recipe, |p, root, _, env| {
        let dir = p.dir.path();
        common::write(
            dir,
            ".fastgate/boundaries/api.toml",
            &format!("paths=['cases/**']\nresources=['web']\n[target.a]\nparallel=true\n{FILES}"),
        );
        for file in ["one", "two", "three"] {
            common::write(dir, &format!("cases/{file}.txt"), file);
        }
        common::write(
            dir,
            "client.sh",
            "test \"$(cat \"$PRIVATE_FILE\")\" = one && echo dirty > \"$PRIVATE_FILE\"\n",
        );
        common::commit(dir, "one warm place");
        let (doc, out) = p.json(RUN, env);
        assert!(out.status.success(), "{doc}");
        assert_eq!(warm::entries(root, "build").len(), 1);
        assert_eq!(
            warm::entries(root, "probe").len(),
            1,
            "one health check per generation for the file group"
        );
        let log = fs::read_to_string(root.join("log")).unwrap();
        let phases: Vec<_> = log
            .lines()
            .filter_map(|s| s.split_once(' ').map(|r| r.0))
            .filter(|s| matches!(*s, "start" | "stop"))
            .collect();
        assert_eq!(phases, ["start", "stop", "start", "stop", "start", "stop"]);
        warm::run(p, warm::GC, env);
        assert_eq!(warm::entries(root, "release"), warm::entries(root, "build"));
    })
}

#[test]
fn cancellation_retires_the_active_file_before_its_stop() {
    use std::io::Read;
    use std::net::TcpListener;
    fixture(FILES, 1, |p, log, env| {
        let notice = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = notice.local_addr().unwrap().port();
        let root = p.dir.path();
        common::write(
            root,
            "client.sh",
            &format!(
                r#"{CLIENT}
exec python3 -c "import socket,fcntl,os; f=open(os.environ['PRIVATE_FILE']); fcntl.flock(f,fcntl.LOCK_EX); s=socket.create_connection(('127.0.0.1',{port}),30); s.sendall(b'x'); assert s.recv(1)"
"#
            ),
        );
        let stop=SCRIPT.replace("stop)",r#"stop)
    python3 -c "import fcntl,sys; f=open(sys.argv[1]); fcntl.flock(f,fcntl.LOCK_EX|fcntl.LOCK_NB)" "$data" || { echo early >> "$LOG"; exit 1; }
"#);
        common::write(root, ".fastgate/resources/scripts/case.sh", &stop);
        common::commit(root, "cancel a live case");
        std::thread::scope(|scope| {
            let run = scope.spawn(|| cancellation::launch(p, &notice, env, false));
            let (mut conn, _) = notice.accept().unwrap();
            let mut mark = [0];
            conn.read_exact(&mut mark).unwrap();
            assert_eq!(mark, [b'x']);
            cancellation::cancel(p, env);
            assert_eq!(conn.read(&mut mark).unwrap(), 0);
            assert!(!run.join().unwrap().status.success());
        });
        let (gc, out) = p.json(&["resources", "gc", "--json"], env);
        assert!(out.status.success(), "{gc}");
        let text = fs::read_to_string(log).unwrap();
        assert_eq!(text.lines().count(), 4, "{text}");
        assert_cycle(&text, text.split_whitespace().nth(1).unwrap());
    })
}

#[test]
fn a_failed_file_does_not_supply_the_next_files_copy() {
    fixture(FILES, 1, |p, log, env| {
        common::write(
            p.dir.path(),
            "client.sh",
            &format!("{CLIENT}\ntest \"$label\" != cases/one.txt\n"),
        );
        common::commit(p.dir.path(), "one red file");
        let (doc, out) = p.json(&["run", "a", "--no-fail-fast", "--json"], env);
        assert_eq!(out.status.code(), Some(1), "{doc}");
        let text = fs::read_to_string(log).unwrap();
        assert_ne!(
            assert_cycle(&text, "cases/one.txt"),
            assert_cycle(&text, "cases/two.txt")
        );
    });
}

#[test]
fn the_native_case_environment_cannot_restore_a_removed_connection() {
    fixture(RUST, 1, |p, log, env| {
        let root = p.dir.path();
        common::write(
            root,
            "observe.sh",
            r#"case " $* " in
*" --list "*)
    test -z "${PGSERVICE-}${PRIVATE_FILE-}${DATABASE_URL-}" || exit 55
    echo listed >> "$LOG.list"
    ;;
esac
exec "$@"
"#,
        );
        let file = root.join(".fastgate/boundaries/api.toml");
        let target = fs::read_to_string(&file).unwrap();
        fs::write(&file, format!("{target}\nwrap=['sh','observe.sh']\n")).unwrap();
        common::commit(root, "verify listing has no inherited connection");
        let mut settings = env.to_vec();
        settings.push(("FASTGATE_NATIVE_CASE_ENV_PGSERVICE", "stale"));
        let (doc, out) = p.json(RUN, &settings);
        assert!(out.status.success(), "{doc}");
        assert!(log.with_extension("list").exists());
    });
}

#[test]
fn two_serial_cases_with_file_resources_can_use_exclusive_capture() {
    // Linux fallback is available only with swap off.
    if fs::read_to_string("/proc/swaps").unwrap().lines().count() > 1 {
        return;
    }
    fixture(RUST, 1, |p, log, env| {
        let root = p.dir.path();
        common::write(
            root,
            ".fastgate/resources/team/web.yaml",
            &format!(
                "{}stop: []\n",
                RECIPE
                    .split_once("stop:")
                    .unwrap()
                    .0
                    .replace("LOGPATH", log.to_str().unwrap())
            ),
        );
        common::commit(root, "file-only fallback");
        let mut settings = env.to_vec();
        settings.push(("FASTGATE_GUARD", "off"));
        let (doc, out) = p.json(RUN, &settings);
        assert!(out.status.success(), "{doc}");
        assert_eq!(
            fs::read_to_string(log)
                .unwrap()
                .matches("test storage::")
                .count(),
            2
        );
    })
}

#[test]
#[ignore = "a service that starts anew for each case takes one case at a time"]
fn concurrent_rust_borrowers_recheck_private_state_while_both_are_live() {
    use std::net::TcpListener;
    if common::guard_off() {
        return;
    }
    fixture(RUST, 2, |p, log, env| {
        let notice = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = notice.local_addr().unwrap().port();
        let barrier = r#"
            use std::{io::Read,net::TcpStream,time::Duration};
            let mut stream=TcpStream::connect(("127.0.0.1",PORT)).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
            stream.write_all(b"x").unwrap();
            let mut mark=[0];
            stream.read_exact(&mut mark).unwrap();
            assert_eq!(mark,[b'y']);
            assert_eq!(fs::read_to_string(&path).unwrap().trim(),label);
        "#
        .replace("PORT", &port.to_string());
        let source = SOURCE.replace(
            "        fs::OpenOptions::new().append(true).open(path)",
            &(barrier + "\n        fs::OpenOptions::new().append(true).open(path)"),
        );
        common::write(p.dir.path(), "src/lib.rs", &source);
        common::commit(p.dir.path(), "two simultaneous copies");
        barrier_clients(p, log, env, &notice);
    })
}

#[test]
fn a_lost_case_supervisor_closes_admission_before_the_next_copy() {
    fixture(RUST, 1, |p, log, env| {
        if common::guard_off() {
            return;
        }
        let root = p.dir.path();
        let file = root.join(".fastgate/boundaries/api.toml");
        let target = fs::read_to_string(&file).unwrap();
        fs::write(
            &file,
            format!("{target}\ncase-wrap=['python3','hold.py']\n"),
        )
        .unwrap();
        common::write(
            root,
            ".fastgate/resources/team/web.yaml",
            &format!(
                "{}stop: []\n",
                RECIPE
                    .split_once("stop:")
                    .unwrap()
                    .0
                    .replace("LOGPATH", log.to_str().unwrap())
            ),
        );
        common::write(
            root,
            "hold.py",
            &format!(
                r#"import os,signal,pathlib
parent=os.getppid()
proc=pathlib.Path("/proc")/str(parent)
assert os.readlink(proc/"exe")=="{}"
assert (proc/"cmdline").read_bytes().split(b"\0")[1]==b"__fastgate-native-cases"
signal.alarm(30)
run=pathlib.Path(os.environ["PRIVATE_FILE"]).parents[2]
control=pathlib.Path("/proc/self/cgroup").read_text().split("0::",1)[1].strip()
borrower=pathlib.Path((run/"native-borrower").read_text().splitlines()[1])
assert borrower.suffix in (".slice",".scope"), borrower
assert pathlib.Path("/sys/fs/cgroup"+control).is_relative_to(borrower), (borrower,control)
with open(os.environ["LOG"],"a") as log:
    print("live",os.getpid(),os.environ["PRIVATE_FILE"],file=log)
os.kill(parent,signal.SIGKILL)
signal.pause()
"#,
                env!("CARGO_BIN_EXE_fastgate")
            ),
        );
        common::commit(root, "supervisor dies with a live borrower");
        let (doc, out) = p.json(&["run", "a", "--no-fail-fast", "--json"], env);
        assert!(
            !out.status.success()
                && doc
                    .to_string()
                    .contains("resource case retirement unconfirmed"),
            "{doc}"
        );
        let text = fs::read_to_string(log).unwrap();
        let rows: Vec<_> = text.lines().collect();
        assert_eq!(rows.len(), 3, "{text}");
        let live = rows[2].strip_prefix("live ").unwrap();
        let (pid, path) = live.split_once(' ').unwrap();
        assert!(
            !Path::new("/proc").join(pid).exists() && !Path::new(path).exists(),
            "{text}"
        );
    })
}

fn barrier_clients(p: &Project, log: &Path, env: &[(&str, &str)], notice: &std::net::TcpListener) {
    use std::io::{Read, Write};
    std::thread::scope(|scope| {
        let run = scope.spawn(|| cancellation::launch(p, notice, env, false));
        let mut live = vec![];
        for _ in 0..2 {
            let (mut stream, _) = notice.accept().unwrap();
            let mut mark = [0];
            stream.read_exact(&mut mark).unwrap();
            assert_eq!(mark, [b'x']);
            live.push(stream);
        }
        let log = fs::read_to_string(log).unwrap();
        assert_eq!(log.matches("ready ").count(), 2, "{log}");
        assert!(!log.contains("stop "), "{log}");
        for mut stream in live {
            stream.write_all(b"y").unwrap();
        }
        let out = run.join().unwrap();
        assert!(out.status.success(), "{}", common::stdout(&out));
    })
}

#[test]
#[ignore = "a service that starts anew for each case takes one case at a time"]
fn both_files_can_hold_separate_copies_at_the_same_time() {
    if common::guard_off() {
        return;
    }
    fixture(FILES, 2, |p, log, env| {
        let notice = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = notice.local_addr().unwrap().port();
        let script=CLIENT.replace("echo dirty", &format!(r#"python3 -c "import socket; s=socket.create_connection(('127.0.0.1',{port}),30); s.sendall(b'x'); assert s.recv(1)==b'y'"
test "$(cat "$PRIVATE_FILE")" = "$label"
echo dirty"#));
        common::write(p.dir.path(), "client.sh", &script);
        common::commit(p.dir.path(), "two simultaneous files");
        barrier_clients(p, log, env, &notice);
    })
}
