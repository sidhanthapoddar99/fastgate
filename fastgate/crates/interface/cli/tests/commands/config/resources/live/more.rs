use super::*;

#[test]
fn a_tag_move_during_create_cannot_change_the_launch_or_publish_the_pass() {
    with_service(|p, images, log, calls, env| {
        fs::write(calls.with_extension("move"), "").unwrap();
        let args = ["run", "a", "--json"];
        let (first, out) = p.json(&args, env);
        assert!(out.status.success(), "{first}");
        assert!(calls.with_extension("moved").is_file());
        assert_eq!(fs::read_to_string(log).unwrap(), "one");
        images.point("one");
        let (second, out) = p.json(&args, env);
        assert!(out.status.success(), "{second}");
        assert_eq!(
            fs::read_to_string(log).unwrap(),
            "oneone",
            "{first} {second}"
        );
    });
}

#[test]
fn a_junit_part_receives_a_private_service_but_the_parent_step_does_not() {
    with_service(|p, _, log, _, env| {
        let root = p.dir.path();
        let api = root.join(".fastgate/boundaries/api.toml");
        let text = fs::read_to_string(&api).unwrap();
        let part = text.replace(
            "[target.a]",
            "[target.a]\nselection='opt-in'\njunit=true\nbudget='30s'",
        );
        fs::write(
            api,
            format!("{part}\n[target.parent]\nrunner='parts'\nparts=['a']\nneeds=['before']"),
        )
        .unwrap();
        fs::write(
            root.join("fastgate.toml"),
            "[step.before]\ncommand=['sh','-c','test -z \"$ENDPOINT\"']\ninputs=['client.py']",
        )
        .unwrap();
        fs::write(root.join("client.py"),format!("{CLIENT}\nwith open(os.environ['FASTGATE_JUNIT'],'w') as report: report.write('<testsuite><testcase name=\"ok\" time=\"0.01\"/></testsuite>')\n")).unwrap();
        common::commit(root, "part");
        let (doc, out) = p.json(&["run", "parent", "--json"], env);
        assert!(out.status.success(), "{doc:#}");
        assert_eq!(fs::read_to_string(log).unwrap(), "one", "{doc}");
        assert_eq!(doc["cases"]["passed"], 1, "{doc}");
    });
}

#[test]
fn live_gc_spares_the_borrower_and_cancellation_retires_its_instance() {
    use std::net::{TcpListener, TcpStream};
    with_service(|p, _, _, calls, env| {
        let notice = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = notice.local_addr().unwrap();
        let client = format!(
            "{CLIENT}\nimport socket\nwith socket.create_connection(('127.0.0.1',{}),30) as s: s.recv(1)\n",
            addr.port()
        );
        fs::write(p.dir.path().join("client.py"), client).unwrap();
        common::commit(p.dir.path(), "wait for cancellation");
        std::thread::scope(|scope| {
            let running = scope.spawn(|| {
                let result = p.json(&["run", "a", "--json"], env);
                let _ = TcpStream::connect(addr);
                result
            });
            let (connection, _) = notice.accept().unwrap();
            let (status, out) = p.json(&["resources", "status", "--json"], env);
            assert!(out.status.success(), "{status}");
            let row = &status["resources"][0];
            assert_eq!(row["state"], "registered", "{status}");
            let id = row["container"].as_str().unwrap();
            let run = row["run"].as_str().unwrap();
            let (gc, out) = p.json(&["resources", "gc", "--json"], env);
            assert!(
                out.status.success() && gc["resources"] == serde_json::json!([]),
                "{gc}"
            );
            assert!(!fs::read_to_string(calls).unwrap().contains(" rm "));
            let (cancel, out) = p.json(&["queue", "cancel", run, "--json"], env);
            assert!(out.status.success(), "{cancel}");
            let (ended, out) = running.join().unwrap();
            drop(connection);
            assert!(!out.status.success(), "{ended}");
            assert!(
                fs::read_to_string(calls)
                    .unwrap()
                    .contains(&format!(" rm -f -v {id}")),
                "{ended}"
            );
            let (after, out) = p.json(&["resources", "status", "--json"], env);
            assert!(
                out.status.success() && after["resources"] == serde_json::json!([]),
                "{after}"
            );
        });
    });
}

#[test]
fn a_rejected_create_does_not_block_the_next_consumer() {
    with_service(|p, _, log, calls, env| {
        let reject = calls.with_extension("reject");
        fs::write(&reject, "").unwrap();
        let (error, out) = p.json(&["run", "a", "--json"], env);
        assert!(!out.status.success() && !log.exists(), "{error}");
        assert!(
            fs::read_to_string(calls).unwrap().contains(" create "),
            "{error}"
        );
        let (status, out) = p.json(&["resources", "status", "--json"], env);
        assert!(
            out.status.success() && status["resources"] == serde_json::json!([]),
            "{status}"
        );
        fs::remove_file(reject).unwrap();
        let (second, out) = p.json(&["run", "b", "--json"], env);
        assert!(out.status.success(), "{second}");
        assert_eq!(fs::read_to_string(log).unwrap(), "one");
    });
}
