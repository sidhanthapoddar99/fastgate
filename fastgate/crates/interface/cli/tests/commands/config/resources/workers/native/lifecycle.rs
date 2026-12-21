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
            &format!("paths=['cases/**']\nresources=['web']\n[target.a]\nthreads=2\n{FILES}"),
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
exec python3 -c "import socket; s=socket.create_connection(('127.0.0.1',{port}),30); s.sendall(b'x'); assert s.recv(1)"
"#
            ),
        );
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
