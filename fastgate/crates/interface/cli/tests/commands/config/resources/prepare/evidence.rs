use super::*;
use std::os::unix::fs::PermissionsExt;

#[test]
fn an_explicit_project_id_does_not_share_across_repositories_or_project_prefixes() {
    fixture(PREPARE, |p, state, env| {
        let root = p.dir.path();
        fs::write(root.join("fastgate.toml"), "[project]\nid='same'\n").unwrap();
        common::commit(root, "same project label");
        run(p, env);
        let separate = Project::new(&[]);
        let nested = root.join("nested");
        for (i, target) in [separate.dir.path(), nested.as_path()]
            .into_iter()
            .enumerate()
        {
            for name in [
                "fastgate.toml",
                "build.sh",
                "seed/one.txt",
                ".fastgate/boundaries/api.toml",
                ".fastgate/resources/store.yaml",
            ] {
                let dst = target.join(name);
                fs::create_dir_all(dst.parent().unwrap()).unwrap();
                fs::copy(root.join(name), dst).unwrap();
            }
            common::commit(if i == 0 { target } else { root }, "same inputs");
            let out = common::fastgate(
                target,
                p.home.path(),
                &["run", "a", "--no-cache", "--json"],
                env,
            );
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stdout)
            );
            assert_eq!(builds(state), i + 2);
        }
    });
}

#[test]
fn nested_directory_modes_survive_both_copies_and_a_mode_edit_rebuilds() {
    let recipe=PREPARE.replace("cat \"$FASTGATE_PREPARED/data\"",r#"test "$(stat -c %a "$FASTGATE_PREPARED/nested")" = 710 && cat "$FASTGATE_PREPARED/data""#);
    fixture(&recipe, |p, state, env| {
        fs::write(
            p.dir.path().join("build.sh"),
            format!("{BUILD}\nmkdir \"$1/nested\"\nchmod 710 \"$1/nested\""),
        )
        .unwrap();
        run(p, env);
        assert_eq!(builds(state), 1);
        let key = key_dir(p);
        fs::set_permissions(
            published(&key).join("nested"),
            fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        run(p, env);
        assert_eq!(builds(state), 2);
    });
}

#[test]
fn unpinned_start_or_ready_fetch_also_bypasses_the_seed() {
    for phase in ["start", "ready"] {
        let recipe = PREPARE
            .replace("identity:\n  run: [cat, 'STATE/version']\n", "")
            .replace(
                "start:\n",
                &format!(
                    "{phase}:\n  - run: [./curl, 'https://example.invalid/data']\n{}",
                    if phase == "ready" { "start:\n" } else { "" }
                ),
            );
        fixture(&recipe, |p, state, env| {
            let tool = p.dir.path().join("curl");
            fs::write(&tool, "#!/bin/sh\nexit 0\n").unwrap();
            fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
            run(p, env);
            assert_eq!(builds(state), 2);
            assert!(!p.home.path().join(".fastgate/resources/prepared").exists());
        });
    }
}

#[test]
fn warm_seed_hit_needs_only_the_launch_probe() {
    let recipe = PREPARE.replace(
        "run: [cat, 'STATE/version']",
        "run: [sh, probe.sh]\n  env:\n    STATE: 'STATE'",
    );
    fixture(&recipe, |p, state, env| {
        fs::write(
            p.dir.path().join("probe.sh"),
            "echo probe >> \"$STATE/probes\"\ncat \"$STATE/version\"",
        )
        .unwrap();
        let args = ["run", "a", "--no-cache", "--json"];
        assert!(p.run(&args, env).status.success());
        fs::write(state.join("probes"), "").unwrap();
        assert!(p.run(&args, env).status.success());
        assert_eq!(fs::read_to_string(state.join("probes")).unwrap(), "probe\n");
    });
}
