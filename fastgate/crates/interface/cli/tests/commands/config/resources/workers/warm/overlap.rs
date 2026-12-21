use super::*;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

pub(super) fn barrier() -> (TcpListener, String) {
    let notice = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = notice.local_addr().unwrap().port();
    let gate = format!(
        r#"python3 -c "import socket; s=socket.create_connection(('127.0.0.1',{port}),40);s.sendall(b'x');assert s.recv(1)""#
    );
    (notice, gate)
}

pub(super) fn wait(notice: &TcpListener) -> TcpStream {
    let (mut conn, _) = notice.accept().unwrap();
    let mut b = [0u8];
    conn.read_exact(&mut b)
        .expect("run exited before the barrier");
    assert_eq!(b, [b'x']);
    conn
}

#[test]
fn warm_borrowers_share_one_preparation_and_gc_respects_every_pin() {
    concurrent(false);
}

#[test]
fn failed_generation_probe_while_pinned_closes_future_handoffs() {
    concurrent(true);
}

fn concurrent(fail_probe: bool) {
    warm(SERVICE, |p, root, log, env| {
        let (notice, hold) = barrier();
        let api = p.dir.path().join(".fastgate/boundaries/api.toml");
        fs::write(
            &api,
            fs::read_to_string(&api)
                .unwrap()
                .replace("runner='command'", "runner='command'\nthreads=1"),
        )
        .unwrap();
        let mut fixed = env.to_vec();
        fixed.push(common::FIXED_QUEUE);
        let env = &fixed[..];
        common::write(
            p.dir.path(),
            "client.sh",
            &format!("{CLIENT}\nif mkdir \"$LOG.first\" 2>/dev/null; then {hold}; fi"),
        );
        let (failed, probe) = barrier();
        if fail_probe {
            let helper = TOOL.replace(
                "test ! -f \"$s/dead\"",
                &format!("if test -f \"$s/dead\"; then {probe}; exit 1; fi"),
            );
            common::write(
                p.dir.path(),
                ".fastgate/resources/scripts/service.sh",
                &helper,
            );
        }
        common::commit(p.dir.path(), "hold borrower");
        std::thread::scope(|scope| {
            let active = scope.spawn(|| cancellation::launch(p, &notice, env, false));
            let mut conn = wait(&notice);
            let replacement = if fail_probe {
                let id = &entries(root, "build")[0];
                fs::write(
                    p.home
                        .path()
                        .join(".fastgate/resources")
                        .join(id)
                        .join("data/dead"),
                    "",
                )
                .unwrap();
                let next = scope.spawn(|| {
                    let out = p.run(&["run", "b", "--json"], env);
                    let _ = TcpStream::connect(failed.local_addr().unwrap());
                    out
                });
                wait(&failed).write_all(b"x").unwrap();
                Some(next)
            } else {
                run(p, &["run", "b", "--json"], env);
                None
            };
            run(p, GC, env);
            assert_eq!(entries(root, "build").len(), 1);
            assert_eq!(entries(root, "start").len(), if fail_probe { 1 } else { 2 });
            assert_eq!(entries(root, "stop").len(), usize::from(!fail_probe));
            assert!(entries(root, "release").is_empty());
            super::idle::age(p, root);
            conn.write_all(b"x").unwrap();
            let result = active.join().unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stdout)
            );
            if let Some(next) = replacement {
                let out = next.join().unwrap();
                assert!(
                    out.status.success(),
                    "{}",
                    String::from_utf8_lossy(&out.stdout)
                );
            }
        });
        if fail_probe {
            assert_eq!(entries(root, "build").len(), 2);
            assert_eq!(entries(root, "release").len(), 1);
        } else {
            let generation = &entries(root, "build")[0];
            let folder = p.home.path().join(".fastgate/resources").join(generation);
            assert_ne!(
                fs::metadata(folder).unwrap().modified().unwrap(),
                std::time::SystemTime::UNIX_EPOCH
            );
        }
        assert_eq!(fs::read_to_string(log).unwrap(), "one\none\n");
        run(p, GC, env);
        assert_eq!(entries(root, "release"), entries(root, "build"));
    });
}

#[test]
fn warm_cancel_during_prepare_cleans_the_recorded_service_before_any_copy() {
    warm(SERVICE, |p, root, log, env| {
        let (notice, hold) = barrier();
        let helper = TOOL.replace("cp seed.txt", &format!("{hold}\n    cp seed.txt"));
        common::write(
            p.dir.path(),
            ".fastgate/resources/scripts/service.sh",
            &helper,
        );
        common::commit(p.dir.path(), "interrupt build");
        std::thread::scope(|scope| {
            let active = scope.spawn(|| cancellation::launch(p, &notice, env, false));
            let mut conn = wait(&notice);
            cancellation::cancel(p, env);
            conn.set_read_timeout(Some(std::time::Duration::from_secs(20)))
                .unwrap();
            assert_eq!(conn.read(&mut [0u8]).unwrap(), 0);
            assert!(!active.join().unwrap().status.success());
        });
        run(p, GC, env);
        assert!(!log.exists());
        assert!(entries(root, "start").is_empty());
        assert_eq!(entries(root, "release"), entries(root, "build"));
    });
}
