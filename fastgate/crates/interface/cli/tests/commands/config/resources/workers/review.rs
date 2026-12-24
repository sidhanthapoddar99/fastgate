use super::*;

fn boundary(p: &Project, change: impl FnOnce(String) -> String) {
    let path = p.dir.path().join(".fastgate/boundaries/api.toml");
    fs::write(&path, change(fs::read_to_string(&path).unwrap())).unwrap();
    common::commit(p.dir.path(), "fixture");
}

/// The client kills its server and then fails, at once or only after fastgate has stopped it for
/// the dead server. Either way the target went wrong by itself, so its old pass answers no more.
#[test]
fn a_run_whose_server_died_ends_the_pass_it_checked_and_the_one_it_did_not_look_for() {
    for late in ["", "    sleep 30\n"] {
        with_fixture(SERVER, |p, log, env| {
            let client = r#"set -eu
if test -f "$LOG"; then
    python3 -c 'import os, select, signal
pid=int(os.environ["SERVICE_PID"])
fd=os.pidfd_open(pid)
os.kill(pid,signal.SIGKILL)
assert select.select([fd],[],[],5)[0]'
LATE    exit 1
fi
touch "$LOG"
"#;
            let client = client.replace("LATE", late);
            fs::write(p.dir.path().join("client.sh"), client).unwrap();
            common::commit(p.dir.path(), "fail second launch");
            let run = ["run", "a", "--json"];
            for way in ["--cache-shadow", "--no-cache"] {
                let _ = fs::remove_file(log);
                let (first, out) = p.json(&run, env);
                assert!(out.status.success() && log.exists(), "{first}");
                let (red, out) = p.json(&["run", "a", way, "--json"], env);
                let said = red.to_string();
                assert!(!out.status.success(), "{way}: {red}");
                assert!(said.contains("background resource"), "{way}: {red}");
                let (again, out) = p.json(&run, env);
                assert!(!out.status.success(), "{way}: {again}");
            }
        });
    }
}

/// Two clients share the server, and each can kill it. The run could not hold what they relied on, so
/// it ends the pass of each one that started, also of one that ended well. A write cap keeps all
/// targets in one worker.
#[test]
fn a_shared_server_that_died_ends_the_pass_of_each_target_that_used_it() {
    let shared = format!("share: run\n{SERVER}");
    with_fixture(&shared, |p, log, env| {
        boundary(p, |s| {
            let (a, b) = s.split_once("[target.b]").unwrap();
            format!("{a}[target.b]{}", b.replace("LOG='", "LOG='/tmp/../"))
        });
        let kills = log.with_file_name("kills");
        const ONE_WORKER: &[&str] = &["--write-cap", "1073741824"];
        for (targets, end, more) in [
            (&["a"][..], "exit 0", &[][..]),
            (&["a", "b"], "exit 0", &[]),
            (&["a", "b"], "sleep 60", &[]),
            (&["a"], "exit 0", ONE_WORKER),
            (&["a", "b"], "exit 0", ONE_WORKER),
        ] {
            let client = r#"set -eu
if test -f KILLS; then
    echo "$LOG" >> KILLS
    python3 -c 'import os, select, signal
try:
    fd=os.pidfd_open(int(os.environ["SERVICE_PID"]))
    signal.pidfd_send_signal(fd,signal.SIGKILL)
    assert select.select([fd],[],[],5)[0]
except ProcessLookupError: pass'
    END
fi
"#;
            let client = client
                .replace("KILLS", kills.to_str().unwrap())
                .replace("END", &format!("{end} # {targets:?} {more:?}"));
            fs::write(p.dir.path().join("client.sh"), client).unwrap();
            common::commit(p.dir.path(), end);
            let plain = [&["run", "--json"], targets].concat();
            let (first, out) = p.json(&plain, env);
            assert!(out.status.success(), "{first}");
            fs::write(&kills, "").unwrap();
            let (red, out) = p.json(&[&plain[..], &["--no-cache"], more].concat(), env);
            assert_eq!(
                out.status.code(),
                Some(3),
                "{targets:?}, {end}, {more:?}: {red}"
            );
            let began = fs::read_to_string(&kills).unwrap();
            fs::remove_file(&kills).unwrap();
            let (again, out) = p.json(&plain, env);
            assert!(out.status.success(), "{again}");
            let started = |name: &str| began.lines().any(|at| at.contains("/../") == (name == "b"));
            assert!(started("a") || started("b"), "{red}");
            for name in targets.iter().filter(|name| started(name)) {
                let reused = &common::target(&again, name)["reused"];
                assert!(
                    reused.is_null(),
                    "{targets:?}, {end}, {more:?}: {name}: {red} {again}"
                );
            }
        }
    });
}

#[test]
fn a_plain_part_still_owns_the_run_scratch_after_a_resource_part() {
    with_fixture(PRIVATE, |p, log, env| {
        boundary(p, |s| {
            let (a, _) = s.split_once("[target.b]").unwrap();
            let first = a.replace(
                "[target.a]",
                "[target.both]\nrunner='parts'\nparts=['a','b']\n[target.a]\nselection='opt-in'",
            );
            format!(
                "{first}[target.b]\nselection='opt-in'\nresources=[]\nrunner='command'\ncommand=['true']\n"
            )
        });
        let (doc, out) = p.json(&["run", "both", "--no-cache", "--json"], env);
        assert!(out.status.success() && log.exists(), "{doc}");
        let private = fs::read_to_string(log).unwrap();
        assert!(!private.contains("/tool_"), "{private}");
    });
}

#[test]
fn missing_identity_uses_admitted_scope_in_both_orders() {
    with_fixture(SERVER, |p, log, env| {
        fs::write(
            p.dir.path().join(".fastgate/resources/file.yaml"),
            PRIVATE.split("ready:").next().unwrap().to_string() + "stop: []\n",
        )
        .unwrap();
        boundary(p, |s| {
            let order = |order: &str| format!("\ntimeout='60s'\nresources=[{order}]");
            s.replace(
                "[target.a]",
                &format!("[target.a]{}", order("'web','file'")),
            )
            .replace(
                "[target.b]",
                &format!("[target.b]{}", order("'file','web'")),
            )
        });
        let (doc, out) = p.json(&["run", "a", "b", "--no-cache", "--json"], env);
        assert!(out.status.success(), "{doc}");
        assert_eq!(fs::read_to_string(log).unwrap().lines().count(), 2, "{doc}");
    });
}

#[test]
fn unavailable_optional_identity_runs_fresh_unless_bound() {
    let unavailable = PRIVATE.replace("printf, 'version-1'", "'false'");
    for required in [false, true] {
        let recipe = if required {
            unavailable.clone()
        } else {
            unavailable.replace("{identity}", "version-1")
        };
        with_fixture(&recipe, |p, log, env| {
            for _ in 0..2 {
                let (doc, out) = p.json(&["run", "a", "--json"], env);
                assert_eq!(out.status.success(), !required, "{doc}");
            }
            if required {
                assert!(!log.exists())
            } else {
                assert_eq!(fs::read_to_string(log).unwrap().lines().count(), 2);
            }
        });
    }
}

#[test]
fn loss_of_server_interrupts_readiness() {
    with_fixture(SERVER, |p, log, env| {
        let text=SERVER.replace(" && printf", &format!(" && kill -KILL \"$pid\" && python3 -c \"import signal; signal.alarm(3); signal.pause()\" ; touch {} ; printf",log.display()));
        fs::write(p.dir.path().join(".fastgate/resources/team/web.yaml"), text).unwrap();
        common::commit(p.dir.path(), "lose service during readiness");
        let (doc, out) = p.json(&["run", "a", "--no-cache", "--json"], env);
        assert!(!out.status.success() && !log.exists(), "{doc}");
    });
}

/// A command without a database of fastgate's can get its own settings for one. A plain flag stays
/// readable in the log, and a token does not.
#[test]
fn resource_step_exports_reach_later_commands_and_only_their_test() {
    let recipe = r#"inputs: []
identity:
  run: [printf, release]
start:
  - run: [sh, -c, 'test -n "$FASTGATE_ID" && test "$FASTGATE_COPY" = 0 && test "$FASTGATE_IDENTITY" = release && test -n "$FASTGATE_PORT" && test -z "$FG_OUTPUT$FG_ID$FG_DIR" && echo "FIRST=hello" >> "$FASTGATE_ENV"']
  - run: [sh, -c, 'test "$FIRST" = hello && echo "SECOND=world" >> "$FASTGATE_ENV"']
ready:
  - run: [sh, -c, 'test "$FIRST $SECOND" = "hello world" && touch "$FASTGATE_DIR/data" && printf "PRIVATE_FILE=%s/data\nPRIVATE_TOKEN=secret-resource-test\nREADY=1\nDATABASE_URL=sqlite:local\nPGSERVICEFILE=local\n" "$FASTGATE_DIR" > "$FASTGATE_ENV"']
stop: []
"#;
    with_fixture(recipe, |p, log, env| {
        fs::write(
            p.dir.path().join("client.sh"),
            r#"set -e
test "$FIRST $SECOND" = "hello world"
test -f "$PRIVATE_FILE"
test -z "$FASTGATE_ENV$FASTGATE_ID$FASTGATE_COPY" || exit 1
test "$DATABASE_URL $PGSERVICEFILE" = "sqlite:local local"
echo "ready=$READY token=$PRIVATE_TOKEN"
echo ok >> "$LOG"
"#,
        )
        .unwrap();
        fs::write(
            p.dir.path().join(".fastgate/resources/second.yaml"),
            "inputs: []\nstart: [{run: [sh, -c, 'test -z \"$FIRST$SECOND\"']}]\nstop: []",
        )
        .unwrap();
        boundary(p, |s| s.replace("['web']", "['web','second']"));
        let (doc, out) = p.json(&["run", "a", "--json"], env);
        assert!(out.status.success() && log.exists(), "{doc}");
        let said = fs::read_to_string(doc["targets"][0]["log"].as_str().unwrap()).unwrap();
        assert!(said.contains("ready=1 token="), "{said}");
        assert!(!said.contains("secret-resource-test"), "{said}");
    });
}
