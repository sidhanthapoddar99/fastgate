use super::*;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

#[test]
fn no_pass_can_be_read_during_stop() {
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
    });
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
        common::commit(p.dir.path(), "hold both services until borrowers drain");
        let (doc, out) = p.json(BOTH, env);
        assert!(!out.status.success(), "{doc}");
        let starts = fs::read_to_string(root.join("starts")).unwrap();
        assert_eq!(starts.lines().count(), 1);
        assert_eq!(
            fs::read_to_string(root.join("stops")).unwrap_or_default(),
            starts,
            "{doc}"
        );
    });
}
