use super::*;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

/// Both clients of a run have the same service, side by side and one after another, and no pass of
/// theirs is stored before it has stopped.
#[test]
fn one_service_for_each_run_and_no_pass_can_be_read_during_its_stop() {
    for serial in [false, true] {
        for action in ["pass", "fail", "edit"] {
            barrier(serial, action);
        }
    }
}

fn barrier(serial: bool, action: &str) {
    service(|p, root, env| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let script = p.dir.path().join("retire.sh");
        let ready = format!(
            r#"if test ! -e "$STATE/seen"; then
touch "$STATE/seen"
python3 -c "import socket; s=socket.create_connection(('127.0.0.1',{}),15); s.sendall(b'!'); assert s.recv(1)"
fi
"#,
            address.port()
        );
        let body = fs::read_to_string(&script).unwrap();
        fs::write(script, format!("{ready}{body}")).unwrap();
        common::commit(p.dir.path(), "inspect passes during retirement");
        std::thread::scope(|scope| {
            let task = scope.spawn(|| {
                let args = if serial {
                    &["run", "a", "b", "--json", "--write-cap", "1073741824"][..]
                } else {
                    BOTH
                };
                let result = p.json(args, env);
                let _ = TcpStream::connect(address);
                result
            });
            let (mut stream, _) = listener.accept().unwrap();
            stream.read_exact(&mut [0]).unwrap();
            let home = p.home.path().join(".fastgate");
            assert!(common::passes(&home).is_empty());
            match action {
                "fail" => fs::write(root.join("blocked"), "").unwrap(),
                "edit" => fs::write(p.dir.path().join("client.sh"), "exit 1").unwrap(),
                _ => (),
            }
            stream.write_all(b"!").unwrap();
            let (doc, out) = task.join().unwrap();
            assert_eq!(out.status.success(), action != "fail", "{doc}");
            assert_eq!(
                common::passes(&home).len(),
                if action == "pass" { 2 } else { 0 },
                "{serial} {action} {doc}"
            );
        });
        if action == "pass" {
            one_service(p, root, env, serial);
        }
    });
}

/// After a run of both clients that passed: they had one service, which has stopped. A reused pass
/// starts none, and the next run that starts a client has a service of its own.
fn one_service(p: &Project, root: &Path, env: &[(&str, &str)], serial: bool) {
    let read = |file: &str| fs::read_to_string(root.join(file)).unwrap();
    let starts = read("starts");
    assert_eq!(starts.lines().count(), 1, "serial {serial}");
    assert_eq!(read("uses"), starts.repeat(2), "serial {serial}");
    assert_eq!(read("stops"), starts, "serial {serial}");
    if serial {
        return;
    }
    common::assert_reused(&p.json(BOTH, env).0, &["a", "b"]);
    assert_eq!(read("starts"), starts);
    let again = p.run(&["run", "a", "b", "--no-cache"], env);
    assert!(again.status.success(), "{}", stderr(&again));
    let after = read("starts");
    assert_eq!(after.lines().count(), 2);
    assert_ne!(after.lines().next(), after.lines().last());
}

#[test]
fn loss_of_a_supervised_sibling_still_retires_the_detached_service() {
    service(|p, root, env| {
        fs::write(
            p.dir.path().join(".fastgate/resources/sibling.yaml"),
            format!("share: run\n{SERVER}"),
        )
        .unwrap();
        let file = p.dir.path().join(".fastgate/boundaries/api.toml");
        fs::write(
            &file,
            fs::read_to_string(&file)
                .unwrap()
                .replace("['web']", "['web','sibling']"),
        )
        .unwrap();
        fs::write(
            p.dir.path().join("client.sh"),
            r#"kill -TERM "$SERVICE_PID"
python3 -c 'import threading; threading.Event().wait(3)'
"#,
        )
        .unwrap();
        for name in ["boot.sh", "retire.sh"] {
            let path = p.dir.path().join(name);
            let script = fs::read_to_string(&path).unwrap();
            fs::write(
                path,
                format!("echo \"$PPID\" >> \"$STATE/supervisors\"\n{script}"),
            )
            .unwrap();
        }
        common::commit(p.dir.path(), "hold both services until borrowers drain");
        let (doc, out) = p.json(BOTH, env);
        assert!(!out.status.success(), "{doc}");
        let owners = fs::read_to_string(root.join("supervisors")).unwrap();
        let owners = owners.lines().collect::<Vec<_>>();
        assert_eq!(owners.len(), 2, "{doc}");
        assert_eq!(
            owners[0], owners[1],
            "the same coordinator must start and stop the resource"
        );
        let starts = fs::read_to_string(root.join("starts")).unwrap();
        assert_eq!(starts.lines().count(), 1);
        assert_eq!(
            fs::read_to_string(root.join("stops")).unwrap_or_default(),
            starts,
            "{doc}"
        );
    });
}

#[test]
fn stop_in_reverse_start_order_after_a_blocked_early_claim() {
    service(|p, root, env| {
        fs::write(
            p.dir.path().join("fastgate.toml"),
            "[step.block]\ncommand=['false']\ninputs=[]\n",
        )
        .unwrap();
        fs::write(
            p.dir.path().join(".fastgate/resources/next.yaml"),
            format!(
                r#"inputs: []
share: run
start:
  - run: [sh, -c, 'echo next >> "$STATE/starts"']
    env:
      STATE: '{}'
stop:
  - run: [sh, -c, 'echo next >> "$STATE/stops"']
    env:
      STATE: '{}'
"#,
                root.display(),
                root.display()
            ),
        )
        .unwrap();
        admission::target(p, |s| {
            s.replace("[target.a]", "[target.a]\nneeds=['block']")
                .replace("[target.b]", "[target.b]\nresources=['next','web']")
        });
        let (doc, out) = p.json(&["run", "a", "b", "--json", "--no-fail-fast"], env);
        let starts = fs::read_to_string(root.join("starts")).unwrap_or_default();
        assert!(
            !out.status.success() && starts.lines().count() == 2 && starts.starts_with("next\n"),
            "{doc}"
        );
        let stops = fs::read_to_string(root.join("stops")).unwrap();
        assert!(starts.lines().rev().eq(stops.lines()), "{starts} {stops}");
    });
}

#[test]
fn an_unrelated_slow_stop_does_not_hide_loss() {
    service(|p, root, env| {
        let client = TcpListener::bind("127.0.0.1:0").unwrap();
        let stop = TcpListener::bind("127.0.0.1:0").unwrap();
        let x = client.local_addr().unwrap();
        let y = stop.local_addr().unwrap();
        fs::write(
            p.dir.path().join(".fastgate/resources/sibling.yaml"),
            format!("share: run\n{SERVER}"),
        )
        .unwrap();
        fs::write(
            p.dir.path().join("client.sh"),
            format!(
                r#"exec python3 -c 'import socket, os, signal, threading
s=socket.create_connection(("127.0.0.1",{}),15)
s.sendall(b"!")
assert s.recv(1)
os.kill(int(os.environ["SERVICE_PID"]),signal.SIGTERM)
threading.Event().wait(3)
s.sendall(b"survived")'
"#,
                x.port()
            ),
        )
        .unwrap();
        let file = p.dir.path().join("retire.sh");
        fs::write(&file,format!(r#"if test ! -e "$STATE/entered"; then
touch "$STATE/entered"
python3 -c 'import socket; s=socket.create_connection(("127.0.0.1",{}),15); s.sendall(b"!"); assert s.recv(1)'
fi
{}"#,y.port(),fs::read_to_string(&file).unwrap())).unwrap();
        admission::target(p, |s| {
            s.replace("[target.a]", "[target.a]\nresources=['sibling']")
                .replace(
                    "command=['sh','client.sh']",
                    "command=['sh','-c','if test -n \"$SERVICE_PID\"; then exec sh client.sh; fi']",
                )
        });
        std::thread::scope(|scope| {
            let task = scope.spawn(|| {
                let out = p.json(BOTH, env);
                for addr in [x, y] {
                    let _ = TcpStream::connect(addr);
                }
                out
            });
            let mut a = client.accept().unwrap().0;
            let mut b = stop.accept().unwrap().0;
            a.read_exact(&mut [0]).unwrap();
            b.read_exact(&mut [0]).unwrap();
            a.write_all(b"!").unwrap();
            let mut bytes = Vec::new();
            let _ = a.read_to_end(&mut bytes);
            b.write_all(b"!").unwrap();
            let (doc, out) = task.join().unwrap();
            assert!(
                !out.status.success() && bytes.is_empty() && root.join("entered").exists(),
                "{doc}"
            );
        });
    });
}
