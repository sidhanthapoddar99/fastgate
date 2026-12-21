//! A warm generation can outlive both the client and its checkout.
use super::overlap::barrier;
use super::*;
use crate::commands::config::resources::cleanup::recovery::interrupt_collector;

const HELPER: &str = ".fastgate/resources/scripts/service.sh";

#[test]
fn a_dead_copy_stops_from_its_generation_after_a_checkout_edit() {
    edited_copy(false);
}

#[test]
fn manual_gc_after_an_edit_uses_only_the_original_generation() {
    edited_copy(true);
}

fn edited_copy(manual: bool) {
    warm(SERVICE, |p, root, _, env| {
        let mut fixed = env.to_vec();
        fixed.push(common::FIXED_QUEUE);
        let env = &fixed[..];
        let (notice, hold) = barrier();
        let dir = p.dir.path();
        let client = if manual {
            CLIENT.to_owned()
        } else {
            format!("{CLIENT}\nif mkdir \"$LOG.first\" 2>/dev/null; then {hold}; fi")
        };
        common::write(dir, "client.sh", &client);
        let helper = TOOL.replace(
            "echo \"stop",
            r#"cat seed.txt >> "$EVENTS/inputs"
    echo "stop"#,
        );
        common::write(dir, HELPER, &helper);
        common::commit(dir, "hold an active copy");
        if manual {
            fs::write(root.join("blocked"), "").unwrap();
            assert!(!p.run(RUN, env).status.success());
            fs::remove_file(root.join("blocked")).unwrap();
        } else {
            drop(interrupt_collector(p, env, RUN, notice));
        }
        let old = entries(root, "start");
        assert_eq!(old.len(), 1);
        common::write(dir, "seed.txt", "two\n");
        common::write(
            dir,
            "client.sh",
            "test \"$(cat \"$PRIVATE_FILE\")\" = two\n",
        );
        common::write(
            dir,
            HELPER,
            &helper.replace("echo \"stop", "echo \"changed"),
        );
        common::commit(dir, "edit both schema and cleanup");
        if manual {
            run(p, GC, env);
            assert_eq!(entries(root, "stop"), old);
            assert_eq!(entries(root, "release"), old);
            assert!(entries(root, "changed").is_empty());
            return;
        }
        let (doc, out) = p.json(RUN, env);
        assert!(
            out.status.success(),
            "{doc} status {}",
            p.json(&["resources", "status", "--json"], env).0
        );
        assert_eq!(entries(root, "stop"), old);
        assert_eq!(entries(root, "release"), old);
        assert_eq!(entries(root, "changed").len(), 1);
        assert_eq!(
            fs::read_to_string(root.join("inputs")).unwrap(),
            "one\ntwo\n"
        );
        run(p, GC, env);
    });
}

#[test]
fn a_killed_recovery_does_not_exhaust_the_dead_copys_retry() {
    warm(SERVICE, |p, root, _, env| {
        let mut fixed = env.to_vec();
        fixed.push(common::FIXED_QUEUE);
        let env = &fixed[..];
        let (notice, hold) = barrier();
        let (cleanup, stop) = barrier();
        let dir = p.dir.path();
        common::write(
            dir,
            "client.sh",
            &format!("{CLIENT}\nif mkdir \"$LOG.first\" 2>/dev/null; then {hold}; fi"),
        );
        let helper = TOOL.replace(
            "echo \"stop",
            &format!("if mkdir \"$EVENTS/once\" 2>/dev/null; then {stop}; fi\n    echo \"stop"),
        );
        common::write(dir, HELPER, &helper);
        common::commit(dir, "interrupt during a recovery stop");
        drop(interrupt_collector(p, env, RUN, notice));
        drop(interrupt_collector(p, env, RUN, cleanup));
        assert!(entries(root, "stop").is_empty());
        let (doc, out) = p.json(RUN, env);
        assert!(
            out.status.success() && !doc.to_string().contains("automatic retry exhausted"),
            "{doc} status {}",
            p.json(&["resources", "status", "--json"], env).0
        );
        assert_eq!(entries(root, "stop").len(), 2);
        run(p, GC, env);
    });
}

#[test]
fn warm_copy_stop_keeps_a_checkout_tool_found_only_on_path() {
    use std::os::unix::fs::PermissionsExt;
    let recipe = SERVICE.replace(
        "run: [sh, .fastgate/resources/scripts/service.sh, stop]\n    env: {EVENTS: 'ROOT'}",
        "run: [retire]\n    env: {PATH: 'bin:/usr/bin:/bin', EVENTS: 'ROOT'}",
    );
    warm(&recipe, |p, root, _, env| {
        let dir = p.dir.path();
        common::write(
            dir,
            "bin/retire",
            "#!/bin/sh\nexec sh .fastgate/resources/scripts/service.sh stop\n",
        );
        fs::set_permissions(dir.join("bin/retire"), fs::Permissions::from_mode(0o700)).unwrap();
        common::commit(dir, "stop through a project PATH entry");
        run(p, RUN, env);
        fs::write(
            dir.join("bin/retire"),
            "#!/bin/sh\n# second version\nexec sh .fastgate/resources/scripts/service.sh stop\n",
        )
        .unwrap();
        common::commit(dir, "change only the copy stop executable");
        run(p, RUN, env);
        assert_eq!(entries(root, "build").len(), 2);
        assert_eq!(entries(root, "stop"), entries(root, "build"));
        run(p, GC, env);
    });
}

#[test]
fn a_changed_generation_snapshot_cannot_supply_the_copy_stop() {
    warm(SERVICE, |p, root, _, env| {
        fs::write(root.join("blocked"), "").unwrap();
        assert!(!p.run(RUN, env).status.success());
        let generation = entries(root, "build").pop().unwrap();
        let file = p
            .home
            .path()
            .join(".fastgate/resources")
            .join(generation)
            .join("release")
            .join(HELPER);
        let original = fs::read(&file).unwrap();
        fs::write(&file, TOOL.replace("echo \"stop", "echo \"changed")).unwrap();
        fs::remove_file(root.join("blocked")).unwrap();
        let (doc, out) = p.json(GC, env);
        assert!(
            !out.status.success() && doc.to_string().contains("stop inputs or program changed"),
            "{doc}"
        );
        assert!(entries(root, "stop").is_empty() && entries(root, "changed").is_empty());
        fs::write(file, original).unwrap();
        run(p, GC, env);
        assert_eq!(entries(root, "stop"), entries(root, "build"));
    });
}

#[test]
fn warm_copy_rejects_an_unusable_snapshot_before_start() {
    warm(SERVICE, |p, root, _, env| {
        run(p, RUN, env);
        let id = entries(root, "build").pop().unwrap();
        let snapshot = p
            .home
            .path()
            .join(".fastgate/resources")
            .join(id)
            .join("release/seed.txt");
        fs::write(&snapshot, "changed\n").unwrap();
        let (doc, out) = p.json(RUN, env);
        assert!(
            !out.status.success() && doc.to_string().contains("stop inputs or program changed"),
            "{doc}"
        );
        assert_eq!(entries(root, "start").len(), 1);
        assert_eq!(queue(env).registered_services().unwrap().len(), 1);
        fs::write(snapshot, "one\n").unwrap();
        run(p, GC, env);
    });
}

#[test]
fn warm_copy_rebuilds_when_only_an_implicit_start_file_changes() {
    let recipe = SERVICE.replace("start:\n", "start:\n  - run: [cat, start.txt]\n");
    warm(&recipe, |p, root, _, env| {
        for text in ["first", "second"] {
            common::write(p.dir.path(), "start.txt", text);
            common::commit(p.dir.path(), text);
            run(p, RUN, env);
        }
        assert_eq!(entries(root, "build").len(), 2);
        run(p, GC, env);
    });
}
