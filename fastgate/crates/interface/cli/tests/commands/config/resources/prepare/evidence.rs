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

#[test]
fn a_contended_hit_confirms_the_borrowers_inputs_before_start() {
    use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
    fixture(PREPARE, |p, state, env| {
        let tmp = tempfile::tempdir().unwrap();
        let other = tmp.path().join("peer");
        p.git(&["worktree", "add", "-q", "--detach", other.to_str().unwrap()]);
        run(p, env);
        let key = key_dir(p);
        let owner = fs::File::open(&key).unwrap();
        owner.lock().unwrap();
        let fd = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).unwrap();
        inotify::add_watch(&fd, &key, WatchFlags::OPEN | WatchFlags::CLOSE_NOWRITE).unwrap();
        let pending = key.parent().unwrap().parent().unwrap().join("preparing");
        let sweep = inotify::add_watch(&fd, pending, WatchFlags::ACCESS).unwrap();
        let input =
            inotify::add_watch(&fd, other.join("seed/one.txt"), WatchFlags::CLOSE_NOWRITE).unwrap();
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                common::fastgate(
                    &other,
                    p.home.path(),
                    &["run", "a", "--no-cache", "--json"],
                    env,
                )
            });
            let waited = wait_for_lock(fd, input, sweep);
            fs::write(other.join("seed/one.txt"), "changed\n").unwrap();
            owner.unlock().unwrap();
            let result = worker.join().unwrap();
            assert!(waited);
            assert!(
                !result.status.success()
                    && String::from_utf8_lossy(&result.stdout)
                        .contains("resource inputs or identity changed"),
                "{}",
                String::from_utf8_lossy(&result.stdout)
            );
            assert_eq!(
                fs::read_to_string(state.join("results")).unwrap(),
                "one\none\n"
            );
        });
    });
}

#[test]
fn populated_read_only_seeds_retire_after_both_build_and_restore() {
    let recipe=PREPARE.replace("cat \"$FASTGATE_PREPARED/data\"",r#"test "$(stat -c %a "$FASTGATE_PREPARED/nested")" = 500 && cat "$FASTGATE_PREPARED/nested/data""#);
    fixture(&recipe, |p, state, env| {
        fs::write(p.dir.path().join("build.sh"),format!("{BUILD}\nmkdir \"$1/nested\"\ncp \"$1/data\" \"$1/nested/data\"\nchmod 500 \"$1/nested\"")).unwrap();
        run(p, env);
        assert_eq!(builds(state), 1);
        let nested = published(&key_dir(p)).join("nested");
        fs::set_permissions(nested, fs::Permissions::from_mode(0o700)).unwrap();
    });
}

#[test]
fn cold_and_restored_workers_get_the_same_private_root_mode() {
    let recipe=PREPARE.replace("cat \"$FASTGATE_PREPARED/data\"",r#"stat -c %a "$FASTGATE_PREPARED" >> "$EVENTS.modes" && chmod 700 "$FASTGATE_PREPARED" && cat "$FASTGATE_PREPARED/data""#);
    fixture(&recipe, |p, state, env| {
        fs::write(
            p.dir.path().join("build.sh"),
            format!("{BUILD}\nchmod 500 \"$1\""),
        )
        .unwrap();
        run(p, env);
        assert_eq!(builds(state), 1);
        assert_eq!(
            fs::read_to_string(state.join("results.modes")).unwrap(),
            "700\n700\n"
        );
    });
}

fn wait_for_lock(fd: rustix::fd::OwnedFd, input: i32, sweep: i32) -> bool {
    use rustix::event::{PollFd, PollFlags, poll};
    use rustix::fs::inotify;
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut buf = [std::mem::MaybeUninit::uninit(); 256];
    let mut reader = inotify::Reader::new(&fd, &mut buf);
    // The first close verifies the key folder on open. The
    // second verifies its claim after the attempt found it locked.
    let mut verified = 0;
    let mut observed = false;
    // Other work can open the key before preparation. Count verification
    // only after the borrower has read the input and swept pending builds.
    let mut swept = false;
    let mut walked = false;
    while verified < 2 {
        let event = match reader.next() {
            Ok(event) => event,
            Err(rustix::io::Errno::AGAIN) => {
                let remaining = deadline
                    .saturating_duration_since(Instant::now())
                    .try_into()
                    .unwrap();
                if poll(&mut [PollFd::new(&fd, PollFlags::IN)], Some(&remaining)).unwrap() != 1 {
                    return false;
                }
                continue;
            }
            Err(why) => panic!("{why}"),
        };
        if event.wd() == input {
            observed = true;
            swept = false;
            verified = 0;
        } else if event.wd() == sweep {
            swept = observed;
            walked = false;
            verified = 0;
        } else if event.file_name().is_some() {
            // The queue may walk the cache for disk accounting.
            walked = true;
        } else if event.events().contains(inotify::ReadFlags::CLOSE_NOWRITE) {
            if swept && !walked {
                verified += 1;
            }
            walked = false;
        }
    }
    true
}
