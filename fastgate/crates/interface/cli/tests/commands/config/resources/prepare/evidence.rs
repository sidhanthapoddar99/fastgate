use super::*;
use fastgate_base::test_wait::HUNG;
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

/// One worker builds the files and the other gets a copy. In both, the folders below the top keep
/// their modes, a folder that nobody can write to has its files, and the top is the worker's own.
#[test]
fn a_built_and_a_restored_seed_have_the_same_files_and_modes() {
    let recipe = PREPARE.replace(
        "cat \"$FASTGATE_PREPARED/data\"",
        r#"cd "$FASTGATE_PREPARED" && test "$(stat -c %a open closed | xargs)" = "710 500" && stat -c %a . >> "$EVENTS.modes" && chmod 700 . && cat closed/data"#,
    );
    fixture(&recipe, |p, state, env| {
        let folders = r#"mkdir "$1/open" "$1/closed"
cp "$1/data" "$1/closed/data"
chmod 710 "$1/open"
chmod 500 "$1/closed" "$1"
"#;
        fs::write(p.dir.path().join("build.sh"), format!("{BUILD}{folders}")).unwrap();
        run(p, env);
        assert_eq!(builds(state), 1);
        let read = |file: &str| fs::read_to_string(state.join(file)).unwrap();
        assert_eq!(read("results"), "one\n".repeat(2));
        assert_eq!(read("results.modes"), "700\n".repeat(2));
        // The test's own folder can only go when each folder in it can be written to.
        let closed = published(&key_dir(p)).join("closed");
        fs::set_permissions(closed, fs::Permissions::from_mode(0o700)).unwrap();
    });
}

fn wait_for_lock(fd: rustix::fd::OwnedFd, input: i32, sweep: i32) -> bool {
    use rustix::event::{PollFd, PollFlags, poll};
    use rustix::fs::inotify;
    use std::time::Instant;
    let deadline = Instant::now() + HUNG;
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
