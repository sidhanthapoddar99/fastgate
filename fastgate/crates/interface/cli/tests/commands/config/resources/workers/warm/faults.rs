use super::*;
use std::io::Write;

#[test]
fn uncertain_migration_defers_release_until_recovery() {
    warm(SERVICE, |p, root, _, env| {
        let mut fail = env.to_vec();
        fail.push(("FG_TEST_UNPROVED_RETIREMENT", "migrate"));
        assert!(!p.run(RUN, &fail).status.success());
        assert_eq!(entries(root, "build").len(), 1);
        assert!(entries(root, "release").is_empty());
        run(p, GC, env);
        assert_eq!(entries(root, "release"), entries(root, "build"));
    });
}

#[test]
fn uncertain_copy_start_defers_its_pin_until_the_worker_tree_is_gone() {
    warm(SERVICE, |p, root, _, env| {
        let mut fail = env.to_vec();
        fail.push(("FG_TEST_UNPROVED_RETIREMENT", "start"));
        let (doc, out) = p.json(RUN, &fail);
        assert_eq!(entries(root, "start").len(), 1);
        assert!(
            !out.status.success() && doc.to_string().contains("cleanup awaits verified"),
            "{doc}"
        );
        run(p, GC, env);
        assert_eq!(entries(root, "stop"), entries(root, "build"));
    });
}

#[test]
fn a_changed_seed_during_the_health_check_blocks_the_handoff() {
    for share in ["per-worker", "run"] {
        warm(&format!("share: {share}\n{SERVICE}"), |p, root, _, env| {
            let (listener, probe) = super::overlap::barrier();
            let helper = TOOL.replace(
                "echo \"probe",
                &format!("if test -f \"$EVENTS/hold\"; then {probe}; fi\n        echo \"probe"),
            );
            common::write(
                p.dir.path(),
                ".fastgate/resources/scripts/service.sh",
                &helper,
            );
            common::commit(p.dir.path(), "block second probe");
            run(p, RUN, env);
            fs::write(root.join("hold"), "").unwrap();
            std::thread::scope(|scope| {
                let next = scope.spawn(|| {
                    let out = p.run(RUN, env);
                    let _ = std::net::TcpStream::connect(listener.local_addr().unwrap());
                    out
                });
                let mut conn = super::overlap::wait(&listener);
                let runtime = env
                    .iter()
                    .find(|v| v.0 == "FASTGATE_PRIVATE_QUEUE")
                    .unwrap()
                    .1;
                let queue =
                    fastgate_queue::Store::at(&Path::new(runtime).join("fastgate/queue")).unwrap();
                let registered = queue.registered_services().unwrap();
                let home = p.home.path().join(".fastgate");
                let service = registered
                    .iter()
                    .find_map(|(reg, keys)| {
                        keys.iter().find_map(|key| {
                            fastgate_resources::Entry::decode(
                                key,
                                home.to_str().unwrap(),
                                reg.run.as_str(),
                                reg.seq,
                            )
                            .unwrap()
                            .filter(|e| e.kept.is_some())
                        })
                    })
                    .unwrap();
                let supervised = service.stop.unwrap().cleanup_scope.is_some();
                common::write(p.dir.path(), "seed.txt", "two\n");
                conn.write_all(b"x").unwrap();
                let out = next.join().unwrap();
                assert!(supervised, "held generation probe has no recovery scope");
                assert!(!out.status.success());
            });
            assert_eq!(entries(root, "start").len(), 1);
            run(p, GC, env);
        });
    }
}

#[test]
fn expired_probe_revokes_the_generation_even_if_it_later_recovers() {
    warm(SERVICE, |p, root, _, env| {
        let helper = TOOL.replace(
            "echo \"probe",
            "if test -f \"$EVENTS/block\"; then sleep 90; fi\n        echo \"probe",
        );
        common::write(
            p.dir.path(),
            ".fastgate/resources/scripts/service.sh",
            &helper,
        );
        let file = p.dir.path().join(".fastgate/boundaries/api.toml");
        fs::write(
            &file,
            fs::read_to_string(&file)
                .unwrap()
                .replace("[target.b]", "[target.b]\ntimeout='2s'"),
        )
        .unwrap();
        common::commit(p.dir.path(), "block generation readiness");
        run(p, RUN, env);
        fs::write(root.join("block"), "").unwrap();
        assert!(!p.run(&["run", "b", "--json"], env).status.success());
        fs::remove_file(root.join("block")).unwrap();
        run(p, RUN, env);
        assert_eq!(entries(root, "build").len(), 2);
        run(p, GC, env);
    });
}

#[test]
fn replacement_and_automatic_collection_share_one_release_retry() {
    warm(SERVICE, |p, root, _, env| {
        fs::write(root.join("poison"), "").unwrap();
        fs::write(root.join("no-release"), "").unwrap();
        let file = p.dir.path().join(".fastgate/boundaries/api.toml");
        let mut config = fs::read_to_string(&file).unwrap();
        config.push_str(&format!(
            "\n[target.c]{}",
            config.split_once("[target.b]").unwrap().1
        ));
        fs::write(&file, config).unwrap();
        common::commit(p.dir.path(), "three waiting borrowers");
        run(p, RUN, env);
        assert!(
            !p.run(
                &[
                    "run",
                    "a",
                    "b",
                    "c",
                    "--no-fail-fast",
                    "--no-cache",
                    "--json"
                ],
                env
            )
            .status
            .success()
        );
        for _ in 0..3 {
            assert!(!p.run(RUN, env).status.success());
        }
        assert_eq!(entries(root, "release").len(), 2);
        fs::remove_file(root.join("no-release")).unwrap();
        run(p, GC, env);
        assert_eq!(entries(root, "release").len(), 3);
    });
}

#[test]
fn unproved_background_retirement_keeps_the_warm_pin() {
    let service = SERVICE.split_once("start:\n").unwrap().0;
    let recipe = format!(
        r#"share: run
{service}start:
  - run: [sleep, '12345']
    background: true
ready:
  - run: [sh, -c, 'if test -n "$FASTGATE_COPY"; then echo PRIVATE_FILE=/dev/null > "$FASTGATE_ENV"; fi']
stop: []
"#
    );
    warm(&recipe, |p, _, _, env| {
        common::write(p.dir.path(), "client.sh", "true");
        common::commit(p.dir.path(), "background service");
        let mut fail = env.to_vec();
        fail.push(("FG_TEST_UNPROVED_RETIREMENT", "12345"));
        let (doc, out) = p.json(RUN, &fail);
        assert!(
            !out.status.success() && doc.to_string().contains("cleanup awaits verified"),
            "{doc}"
        );
        run(p, GC, env);
    });
}

#[test]
fn forbidden_search_directories_do_not_reach_a_resource_or_its_cleanup() {
    warm(SERVICE, |p, root, _, env| {
        let helper = TOOL.replace(
            "set -eu",
            "set -eu\ncase $PATH in *forbidden-example*) exit 40;; esac",
        );
        common::write(
            p.dir.path(),
            ".fastgate/resources/scripts/service.sh",
            &helper,
        );
        common::commit(p.dir.path(), "verify resource path");
        let mut clean = env.to_vec();
        clean.push((
            "PATH",
            "/nonexistent/forbidden-example/.cswap/bin:/usr/bin:/bin",
        ));
        run(p, RUN, &clean);
        run(p, RUN, &clean);
        run(p, GC, &clean);
        assert_eq!(entries(root, "build").len(), 1);
        assert_eq!(entries(root, "release"), entries(root, "build"));
    });
}
