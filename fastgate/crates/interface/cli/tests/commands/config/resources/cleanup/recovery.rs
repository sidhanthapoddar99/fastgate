use super::*;
use std::io::Write;
use std::net::{TcpListener, TcpStream};

#[test]
fn quarantined_stop_cannot_block_an_unrelated_grant_or_run_again_during_sizing() {
    fixture(|p, path, env| {
        let stop = p.dir.path().join("stop.sh");
        fs::write(
            &stop,
            format!(
                "echo attempt >> \"$STORE/attempts\"\n{}",
                fs::read_to_string(&stop).unwrap()
            ),
        )
        .unwrap();
        fs::write(path.join("blocked"), "").unwrap();
        fs::write(
            p.dir.path().join(".fastgate/resources/other.yaml"),
            "inputs: []\nstart: [{run: ['true']}]\nstop: []",
        )
        .unwrap();
        let api = p.dir.path().join(".fastgate/boundaries/api.toml");
        fs::OpenOptions::new()
            .append(true)
            .open(api)
            .unwrap()
            .write_all(
                b"\n[target.unrelated]\nresources=['other']\nrunner='command'\ncommand=['true']\n",
            )
            .unwrap();
        common::commit(p.dir.path(), "separate consumer");
        assert!(!p.run(RUN, env).status.success());
        for _ in 0..2 {
            let (doc, out) = p.json(&["run", "unrelated", "--no-cache", "--json"], env);
            assert!(out.status.success(), "{doc}");
        }
        assert_eq!(
            fs::read_to_string(path.join("attempts"))
                .unwrap()
                .lines()
                .count(),
            2
        );
        fs::remove_file(path.join("blocked")).unwrap();
        assert!(p.run(GC, env).status.success());
    });
}

#[test]
fn collector_death_does_not_let_a_second_stop_overlap_a_detached_helper() {
    fixture(|p, path, env| {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = socket.local_addr().unwrap().port();
        let child = format!(
            r#"import fcntl,os,socket
from pathlib import Path
root=Path(os.environ['STORE'])
if (root/'block').exists():raise SystemExit(1)
if not (root/'armed').exists():
    (root/'armed').touch()
    os.closerange(3,65536)
    if os.fork():
        os.wait()
        raise SystemExit(1)
    os.setsid()
    lock=(root/'overlap.lock').open('w')
    fcntl.flock(lock,fcntl.LOCK_EX)
    s=socket.create_connection(('127.0.0.1',{port}),30)
    s.recv(1)
    raise SystemExit(1)
with (root/'overlap.lock').open('r') as lock:
    try:fcntl.flock(lock,fcntl.LOCK_EX|fcntl.LOCK_NB)
    except BlockingIOError:
        (root/'overlap').touch()
        raise SystemExit(1)
os.execl("/bin/sh","sh","stop.sh")
"#
        );
        fs::write(p.dir.path().join("hold.py"), child).unwrap();
        change(p, |s| {
            s.replace("[sh, stop.sh]", "[/usr/bin/python3, hold.py]")
        });
        fs::write(path.join("block"), "").unwrap();
        assert!(!p.run(RUN, env).status.success());
        fs::remove_file(path.join("block")).unwrap();
        let mut collector = Command::new(env!("CARGO_BIN_EXE_fastgate"));
        collector
            .current_dir(p.dir.path())
            .args(GC)
            .env_clear()
            .env("HOME", p.home.path())
            .env("PATH", std::env::var_os("PATH").unwrap())
            .envs(env.iter().copied());
        let scratch = common::fixture::runtime();
        collector.env("FG_TEST_RUNTIME", common::scratch_runtime(scratch.path()));
        for k in ["XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS"] {
            if let Some(v) = std::env::var_os(k) {
                collector.env(k, v);
            }
        }
        let mut process = collector.spawn().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || tx.send(socket.accept().unwrap().0));
        let connection = rx.recv_timeout(std::time::Duration::from_secs(15));
        let _ = process.kill();
        let _ = process.wait();
        if connection.is_err() {
            let _ = TcpStream::connect(("127.0.0.1", port));
        }
        let _ = waiter.join().unwrap();
        let socket = connection.unwrap();
        let (doc, out) = p.json(GC, env);
        drop(socket);
        assert!(
            !path.join("overlap").exists() && out.status.success(),
            "{doc}"
        );
    });
}
