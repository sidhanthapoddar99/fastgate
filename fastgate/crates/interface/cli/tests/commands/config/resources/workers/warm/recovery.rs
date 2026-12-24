//! A warm generation can outlive both the client and its checkout.
use super::overlap::barrier;
use super::*;
use crate::commands::config::resources::cleanup::recovery::interrupt_collector;

const HELPER: &str = ".fastgate/resources/scripts/service.sh";

/// The copy stops before anything is released, and both only with the files that the service started
/// with: not with other ones in their place, and not with those of the checkout.
#[test]
fn manual_gc_stops_and_releases_with_only_the_original_files() {
    warm(SERVICE, |p, root, log, env| {
        let dir = p.dir.path();
        fs::write(root.join("blocked"), "").unwrap();
        assert!(!p.run(RUN, env).status.success());
        assert!(log.exists(), "the test itself ran");
        assert!(!p.run(GC, env).status.success());
        assert!(entries(root, "release").is_empty());
        fs::remove_file(root.join("blocked")).unwrap();
        let built = entries(root, "build");
        assert_eq!(built.len(), 1);

        let edited = TOOL
            .replace("echo \"stop", "echo \"changed")
            .replace("echo \"release", "echo \"changed");
        let resources = p.home.path().join(".fastgate/resources");
        let kept = resources.join(&built[0]).join("release").join(HELPER);
        let original = fs::read(&kept).unwrap();
        fs::write(&kept, &edited).unwrap();
        let (doc, out) = p.json(GC, env);
        assert!(!out.status.success(), "{doc}");
        let said = doc.to_string();
        assert!(said.contains("stop inputs or program changed"), "{doc}");
        for word in ["stop", "release", "changed"] {
            assert!(entries(root, word).is_empty(), "{word}");
        }
        fs::write(kept, original).unwrap();

        common::write(dir, "seed.txt", "two\n");
        common::write(dir, HELPER, &edited);
        common::commit(dir, "edit the schema, the stop and the release");
        run(p, GC, env);
        assert_eq!(entries(root, "stop"), built);
        assert_eq!(entries(root, "release"), built);
        assert!(entries(root, "changed").is_empty());
    });
}

#[test]
fn a_dead_copy_stops_from_its_generation_after_a_checkout_edit() {
    warm(SERVICE, |p, root, _, env| {
        let mut fixed = env.to_vec();
        fixed.push(common::FIXED_QUEUE);
        let env = &fixed[..];
        let (notice, hold) = barrier();
        let dir = p.dir.path();
        let client = format!("{CLIENT}\nif mkdir \"$LOG.first\" 2>/dev/null; then {hold}; fi");
        common::write(dir, "client.sh", &client);
        let helper = TOOL.replace(
            "echo \"stop",
            r#"cat seed.txt >> "$EVENTS/inputs"
    echo "stop"#,
        );
        common::write(dir, HELPER, &helper);
        common::commit(dir, "hold an active copy");
        drop(interrupt_collector(p, env, RUN, notice));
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
