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
                .replace("runner='command'", "runner='command'\nparallel=false"),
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

#[test]
fn a_borrower_killed_after_the_replacement_is_admitted_is_collected_in_that_run() {
    drain_after_death(false, None);
}

#[test]
fn warm_drain_keeps_an_unrelated_failed_stop_charged_without_refusing_a_returned_pin() {
    drain_after_death(true, None);
}

#[test]
fn a_drain_shows_the_failed_stop_reason_or_the_withholding_notice() {
    drain_after_death(false, Some(false));
    drain_after_death(false, Some(true));
}

fn drain_after_death(unrelated: bool, secret: Option<bool>) {
    use crate::commands::config::resources::cleanup::recovery::interrupt_collector;
    warm(SERVICE, |p, root, log, env| {
        let (notice, hold) = barrier();
        let (kill, crash) = barrier();
        let (failed, probe) = barrier();
        let api = p.dir.path().join(".fastgate/boundaries/api.toml");
        fs::write(
            &api,
            fs::read_to_string(&api).unwrap().replace(
                "runner='command'",
                "runner='command'\nparallel=false\ntimeout='30s' ",
            ),
        )
        .unwrap();
        if unrelated {
            let config = fs::read_to_string(&api).unwrap();
            let (a, b) = config.split_once("[target.b]").unwrap();
            fs::write(
                &api,
                a.replace("resources=['web']", "resources=['aux','web']"),
            )
            .unwrap();
            common::write(
                p.dir.path(),
                ".fastgate/boundaries/other.toml",
                &format!("paths=['seed.txt']\nresources=['web']\n[target.b]{b}"),
            );
            common::write(
                p.dir.path(),
                ".fastgate/resources/aux.yaml",
                &format!(
                    r#"inputs: []
start:
  - run: [touch, "{{dir}}/started"]
stop:
  - run: [sh, -c, 'test -f "$EVENTS/allow"']
    env: {{EVENTS: '{}'}}
"#,
                    root.display()
                ),
            );
        }
        let mut settings = env.to_vec();
        settings.push(common::FIXED_QUEUE);
        let env = &settings[..];
        common::write(
            p.dir.path(),
            "client.sh",
            &format!("{CLIENT}\nif mkdir \"$LOG.first\" 2>/dev/null; then {hold}; {crash}; fi"),
        );
        let helper = TOOL.replace(
            "test ! -f \"$s/dead\"",
            &format!("if test -f \"$s/dead\"; then {probe}; exit 1; fi"),
        );
        common::write(
            p.dir.path(),
            ".fastgate/resources/scripts/service.sh",
            &helper,
        );
        if let Some(hide) = secret {
            // Only the generation can mark this run sensitive.
            let client = p.dir.path().join("client.sh");
            fs::write(
                &client,
                fs::read_to_string(&client)
                    .unwrap()
                    .replace("PRIVATE_FILE", "COPY_FILE"),
            )
            .unwrap();
            let helper = helper.replace("PRIVATE_FILE", "COPY_FILE").replace(
                "stop)",
                r#"stop)
    if test ! -f "$EVENTS/allow"; then echo "copy stop refused" >&2; exit 1; fi"#,
            );
            let helper = if hide {
                helper
            } else {
                helper.replace("ADMIN_TOKEN", "ADMIN_MODE")
            };
            common::write(
                p.dir.path(),
                ".fastgate/resources/scripts/service.sh",
                &helper,
            );
        }
        common::commit(p.dir.path(), "owner dies while another run drains");
        std::thread::scope(|scope| {
            let active = scope.spawn(|| interrupt_collector(p, env, RUN, kill));
            let mut borrower = wait(&notice);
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
            let replacement = scope.spawn(|| {
                let result = p.json(&["run", "b", "--json"], env);
                let _ = TcpStream::connect(failed.local_addr().unwrap());
                result
            });
            let mut probe = wait(&failed);
            borrower.write_all(b"x").unwrap();
            drop(active.join().unwrap());
            probe.write_all(b"x").unwrap();
            let (doc, out) = replacement.join().unwrap();
            if let Some(hide) = secret {
                assert!(!out.status.success());
                let log = fs::read_to_string(doc["targets"][0]["log"].as_str().unwrap()).unwrap();
                for text in [doc["diagnostics"].to_string(), log] {
                    assert_eq!(text.contains("copy stop refused"), !hide, "{text}");
                    assert_eq!(text.contains("may hold a secret"), hide, "{text}");
                }
            } else {
                assert!(out.status.success(), "{doc}");
            }
        });
        if secret.is_some() {
            fs::write(root.join("allow"), "").unwrap();
            run(p, GC, env);
            return;
        }
        if unrelated {
            let (doc, _) = p.json(&["resources", "status", "--json"], env);
            assert!(
                doc["resources"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|row| row["name"] == "aux" && row["state"] == "retained"),
                "{doc}"
            );
            fs::write(root.join("allow"), "").unwrap();
        }
        assert_eq!(entries(root, "stop").len(), 2);
        assert_eq!(entries(root, "release").len(), 1);
        assert_eq!(fs::read_to_string(log).unwrap(), "one\none\n");
        run(p, GC, env);
    })
}

#[test]
fn warm_cases_start_together_after_one_check_and_revalidate_inputs() {
    let recipe = format!("{}\nstop: []\n", SERVICE.split_once("\nstop:").unwrap().0);
    warm(&recipe, |p, root, _, env| {
        let (notice, hold) = barrier();
        let dir = p.dir.path();
        let helper = TOOL.replace("start)", &format!("start)\n    {hold}"));
        common::write(dir, ".fastgate/resources/scripts/service.sh", &helper);
        common::write(
            dir,
            ".fastgate/boundaries/api.toml",
            &format!(
                "paths=['cases/**']\nresources=['web']\n[target.a]\nparallel=true\ntimeout='30s'\n{}",
                native::FILES
            ),
        );
        for file in ["one", "two", "three"] {
            common::write(dir, &format!("cases/{file}.txt"), file);
        }
        common::write(dir, "client.sh", "test -f \"$PRIVATE_FILE\"\n");
        common::commit(dir, "overlap two starts then invalidate the third");
        std::thread::scope(|scope| {
            let active = scope.spawn(|| cancellation::launch(p, &notice, env, false));
            let mut first = wait(&notice);
            let mut second = wait(&notice);
            common::write(dir, "seed.txt", "changed\n");
            first.write_all(b"x").unwrap();
            second.write_all(b"x").unwrap();
            let out = active.join().unwrap();
            assert!(!out.status.success());
            assert!(
                String::from_utf8_lossy(&out.stdout).contains("inputs changed between cases"),
                "{out:?}"
            );
        });
        assert_eq!(entries(root, "probe").len(), 1);
        assert_eq!(entries(root, "start").len(), 2);
        common::write(dir, "seed.txt", "one\n");
        run(p, GC, env);
    })
}

#[test]
fn warm_cases_recheck_an_external_answer_before_the_next_start() {
    let recipe = format!(
        r#"identity:
  run: [sh, -c, 'cat "$EVENTS/version"']
  env: {{EVENTS: 'ROOT'}}
{SERVICE}"#
    );
    warm(&recipe, |p, root, _, env| {
        let dir = p.dir.path();
        fs::write(root.join("version"), "v1").unwrap();
        common::write(
            dir,
            ".fastgate/boundaries/api.toml",
            &format!(
                "paths=['cases/**']\nresources=['web']\n[target.a]\nparallel=false\n{}",
                native::FILES
            ),
        );
        for file in ["one", "two"] {
            common::write(dir, &format!("cases/{file}.txt"), file);
        }
        common::write(
            dir,
            "client.sh",
            &format!("printf v2 > '{}/version'\n", root.display()),
        );
        common::commit(dir, "external answer changes after first copy");
        let (doc, out) = p.json(RUN, env);
        assert_eq!(entries(root, "start").len(), 1, "{doc}");
        assert!(
            !out.status.success() && doc.to_string().contains("identity changed between cases"),
            "{doc}"
        );
        assert_eq!(entries(root, "probe").len(), 1);
        fs::write(root.join("version"), "v1").unwrap();
        run(p, GC, env);
    });
}

#[test]
fn a_peer_health_probe_invalidates_an_earlier_borrowers_masks() {
    warm(SERVICE, |p, root, _, env| {
        let (notice, hold) = barrier();
        let dir = p.dir.path();
        let api = dir.join(".fastgate/boundaries/api.toml");
        fs::write(
            &api,
            fs::read_to_string(&api)
                .unwrap()
                .replace("runner='command'", "runner='command'\nparallel=false"),
        )
        .unwrap();
        let helper=TOOL.replace("echo \"probe $g\"",r#"if test -f "$s/latest"; then value=peer-secret-value; else value=first-secret-value; fi
        echo "ADMIN_TOKEN=$value" > "$FASTGATE_ENV"
        echo "$value" > "$s/latest"
        echo "probe $g""#).replace("stop)",r#"stop)
    if test -e "$EVENTS/refuse"; then cat "$s/latest" >&2; exit 1; fi"#);
        common::write(dir, ".fastgate/resources/scripts/service.sh", &helper);
        common::write(
            dir,
            "client.sh",
            &format!("{CLIENT}\nif mkdir \"$LOG.first\" 2>/dev/null; then {hold}; fi"),
        );
        common::commit(dir, "refresh generation secret");
        let mut settings = env.to_vec();
        settings.push(common::FIXED_QUEUE);
        let env = &settings[..];
        std::thread::scope(|scope| {
            let active = scope.spawn(|| cancellation::launch(p, &notice, env, false));
            let mut conn = wait(&notice);
            run(p, &["run", "b", "--json"], env);
            fs::write(root.join("refuse"), "").unwrap();
            conn.write_all(b"x").unwrap();
            let out = active.join().unwrap();
            assert!(!out.status.success());
            let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            let log = fs::read_to_string(doc["targets"][0]["log"].as_str().unwrap()).unwrap();
            for text in [doc["diagnostics"].to_string(), log] {
                assert!(
                    !text.contains("peer-secret-value"),
                    "peer secret reached output"
                );
                assert!(text.contains("may hold a secret"), "{text}");
            }
        });
        fs::remove_file(root.join("refuse")).unwrap();
        run(p, GC, env);
    });
}
