//! Hold two independent consumers live, then cancel just one during setup or use.
use super::*;
use std::io::Write;
use std::net::{TcpListener, TcpStream};

fn fixture(p: &Project, during_ready: bool, freeze_worker: bool) -> TcpListener {
    let notice = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = notice.local_addr().unwrap().port();
    let root = p.dir.path();
    let step = if during_ready {
        ". ./barrier.sh"
    } else {
        "true"
    };
    let service=SERVER.replace("touch \"$FASTGATE_DIR/data\" && echo", r#"touch "$FASTGATE_DIR/data"; python3 -c "import signal; signal.pause()" & echo "$!" > "$FASTGATE_DIR/descendant"; echo"#)
        .replace(" && printf", &format!(" && {step} && printf"));
    fs::write(root.join(".fastgate/resources/team/web.yaml"), service).unwrap();
    // It holds until the test answers or ends, for a cancelled run beside it can take a minute.
    fs::write(root.join("barrier.sh"),format!(r#"set -eu
echo "$pid" > "$FASTGATE_DIR/server"
python3 -c "import os,socket; s=socket.create_connection(('127.0.0.1',{port}),30); s.settimeout(None); s.sendall(os.fsencode(os.environ['FASTGATE_DIR'])+b'\n'); assert s.recv(1)"
"#)).unwrap();
    let body = if during_ready {
        "true"
    } else {
        r#"export FASTGATE_DIR=$(dirname "$PRIVATE_FILE")
pid=$SERVICE_PID
. ./barrier.sh"#
    };
    // Force cancellation to retire the runner without its Drop handlers.
    let before = if freeze_worker {
        format!(
            "if test \"$(wc -l < \"$LOG\")\" -eq 1; then test \"$(readlink /proc/$PPID/exe)\" = '{}' && kill -STOP \"$PPID\" || exit 1; fi",
            env!("CARGO_BIN_EXE_fastgate")
        )
    } else {
        String::new()
    };
    fs::write(
        root.join("client.sh"),
        format!("set -eu\necho \"$PRIVATE_FILE\" >> \"$LOG\"\n{before}\n{body}\n"),
    )
    .unwrap();
    common::commit(root, "hold a child and a grandchild");
    notice
}

pub(super) fn launch(
    p: &Project,
    notice: &TcpListener,
    env: &[(&str, &str)],
    gate: bool,
) -> std::process::Output {
    let args: &[&str] = if gate {
        &["gate", "--test-target", "a", "--no-cache", "--json"]
    } else {
        &["run", "a", "--json"]
    };
    let result = p.run(args, env);
    // Release accept even when a run ends before the barrier.
    let _ = TcpStream::connect(notice.local_addr().unwrap());
    result
}

fn live(notice: &TcpListener) -> (TcpStream, std::path::PathBuf, Vec<std::path::PathBuf>) {
    use std::io::BufRead;
    let (conn, _) = notice.accept().unwrap();
    let mut path = String::new();
    std::io::BufReader::new(&conn).read_line(&mut path).unwrap();
    let path = std::path::PathBuf::from(path.trim_end());
    assert!(path.is_absolute());
    let pids = ["server", "descendant"].map(|f| {
        let pid = fs::read_to_string(path.join(f)).unwrap();
        Path::new("/proc").join(pid.trim())
    });
    assert!(pids.iter().all(|p| p.exists()));
    (conn, path, pids.to_vec())
}

pub(super) fn cancel(p: &Project, env: &[(&str, &str)]) {
    let (queue, out) = p.json(&["queue", "--json"], env);
    assert!(out.status.success(), "{queue}");
    let run = queue["queue"]["running"][0]["run"]
        .as_str()
        .unwrap_or_else(|| panic!("{queue}"));
    let (cancel, out) = p.json(&["queue", "cancel", run, "--json"], env);
    assert!(out.status.success(), "{cancel}");
}

enum Case {
    Ready,
    Client,
    FrozenRun,
    FrozenGate,
}

fn exercise(case: Case) {
    match case {
        Case::Ready | Case::FrozenGate => beside_a_live_peer(|| cancelled(case)),
        Case::Client | Case::FrozenRun => cancelled(case),
    }
}

/// Runs `during` while a run of another project holds its own server, which must outlive it.
fn beside_a_live_peer(during: impl FnOnce()) {
    with_fixture(SERVER, |peer, _, env| {
        let notice = fixture(peer, false, false);
        std::thread::scope(|scope| {
            let running = scope.spawn(|| launch(peer, &notice, env, false));
            let (mut stream, dir, pids) = live(&notice);
            during();
            // A run that ended by itself took its own server along.
            if running.is_finished() {
                let ended = running.join().unwrap();
                panic!("the peer's run ended by itself: {ended:?}");
            }
            assert!(dir.exists() && pids.iter().all(|p| p.exists()));
            stream.write_all(b"x").unwrap();
            assert!(running.join().unwrap().status.success());
        });
    });
}

fn cancelled(case: Case) {
    let during_ready = matches!(case, Case::Ready);
    let freeze_worker = matches!(case, Case::FrozenRun | Case::FrozenGate);
    let gate = matches!(case, Case::FrozenGate);
    with_fixture(SERVER, |p, _, env| {
        let one = fixture(p, during_ready, freeze_worker);
        std::thread::scope(|scope| {
            let victim = scope.spawn(|| launch(p, &one, env, gate));
            let (_blocked, dir, owned) = live(&one);
            cancel(p, env);
            let result = victim.join().unwrap();
            assert!(!result.status.success());
            let _ = one.accept().unwrap();
            assert!(
                !dir.exists() && owned.iter().all(|p| !p.exists()),
                "{dir:?} dir={} processes={:?} {} {}",
                dir.exists(),
                owned
                    .iter()
                    .map(|path| fs::read_to_string(path.join("stat")).ok())
                    .collect::<Vec<_>>(),
                stderr(&result),
                String::from_utf8_lossy(&result.stdout)
            );
            let scratch = env
                .iter()
                .find(|(name, _)| *name == "FG_TEST_RUNTIME")
                .unwrap()
                .1;
            let claims = Path::new(scratch).join("fastgate/scratch");
            let leftovers: Vec<_> = fs::read_dir(claims)
                .unwrap()
                .flatten()
                .filter(|f| f.path().is_dir())
                .map(|f| f.file_name())
                .collect();
            assert!(leftovers.is_empty(), "{leftovers:?} {}", stderr(&result));

            let retry = scope.spawn(|| launch(p, &one, env, false));
            let (mut fresh, _, _) = live(&one);
            fresh.write_all(b"x").unwrap();
            assert!(retry.join().unwrap().status.success());
        });
    });
}

#[test]
fn cancellation_retires_the_private_background_server() {
    exercise(Case::Client);
}

#[test]
fn cancellation_during_readiness_leaves_a_live_peer_alone() {
    exercise(Case::Ready);
}

#[test]
fn forced_cancellation_reclaims_private_scratch_after_the_worker_is_gone() {
    exercise(Case::FrozenRun);
}

#[test]
fn forced_gate_cancellation_reclaims_both_scratch_claims_before_retry() {
    exercise(Case::FrozenGate);
}

#[test]
fn cancellation_during_shared_readiness_drains_the_service_tree() {
    with_fixture(SERVER, |p, log, env| {
        let notice = fixture(p, true, false);
        let yaml = p.dir.path().join(".fastgate/resources/team/web.yaml");
        fs::write(
            &yaml,
            format!(
                "share: run\n{}",
                fs::read_to_string(&yaml)
                    .unwrap()
                    .replace(". ./barrier.sh", "export pid && sh barrier.sh")
            ),
        )
        .unwrap();
        common::commit(p.dir.path(), "share readiness");
        std::thread::scope(|scope| {
            let victim = scope.spawn(|| {
                let out = p.run(&["run", "a", "b", "--json"], env);
                let _ = TcpStream::connect(notice.local_addr().unwrap());
                out
            });
            let (_wait, dir, pids) = live(&notice);
            cancel(p, env);
            let out = victim.join().unwrap();
            assert!(!out.status.success() && !log.exists());
            assert!(
                !dir.exists() && pids.iter().all(|pid| !pid.exists()),
                "{dir:?} {pids:?}"
            );
        });
    });
}
