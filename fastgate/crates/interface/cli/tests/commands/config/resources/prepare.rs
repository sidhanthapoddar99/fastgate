//! A preparation builds a file tree once. No worker gets a writable cache path.
use super::*;
use std::fs;
const PREPARE: &str = r#"inputs: ['seed/*.txt']
identity:
  run: [cat, 'STATE/version']
prepare:
  - run: [sh, build.sh, "{prepared}"]
    env:
      STATE: 'STATE'
start:
  - run: [sh, -c, 'cat "$FASTGATE_PREPARED/data" >> "$EVENTS" && echo dirty > "$FASTGATE_PREPARED/data"']
    env:
      EVENTS: 'STATE/results'
stop: []
"#;

const BUILD: &str = r#"set -eu
echo build >> "$STATE/events"
cat seed/*.txt > "$1/data"
test ! -e "$STATE/block"
"#;

fn fixture(recipe: &str, check: impl FnOnce(&Project, &Path, &[(&str, &str)])) {
    let state = tempfile::tempdir().unwrap();
    let root = state.path();
    fs::write(root.join("version"), "v1").unwrap();
    let text = recipe
        .replace("'STATE", "'ROOT")
        .replace("ROOT", root.to_str().unwrap());
    let p = Project::new(&[
        ("fastgate.toml", "[share]\nmemory = \"512MiB\"\n"),
        ("build.sh", BUILD),
        ("seed/one.txt", "one\n"),
        (".fastgate/resources/store.yaml", &text),
        (
            ".fastgate/boundaries/api.toml",
            "paths=['src/**']\nresources=['store']\n[target.a]\nrunner='command'\ncommand=['true']\n[target.b]\nrunner='command'\ncommand=['true']",
        ),
    ]);
    common::commit(p.dir.path(), "prepared resource");
    // Both copies and the runner fit a small part of the memory these tests share.
    let home = p.home.path().join(".fastgate");
    fs::create_dir_all(&home).unwrap();
    fs::write(
        home.join("fastgate.toml"),
        "[resources]\ncontainer-memory='64MiB'",
    )
    .unwrap();
    let runtime = common::fixture::runtime();
    let scratch = common::scratch_runtime(runtime.path());
    let env = [
        ("MISE_OFFLINE", "1"),
        ("FASTGATE_PRIVATE_QUEUE", runtime.path().to_str().unwrap()),
        ("FG_TEST_RUNTIME", scratch.to_str().unwrap()),
    ];
    check(&p, root, &env);
}

fn run(p: &Project, env: &[(&str, &str)]) {
    let (doc, out) = p.json(&["run", "a", "b", "--no-cache", "--json"], env);
    assert!(out.status.success(), "{doc}");
}

fn builds(dir: &Path) -> usize {
    fs::read_to_string(dir.join("events"))
        .unwrap()
        .lines()
        .count()
}

#[test]
fn prepare_once_for_two_workers_and_rebuild_after_membership_tool_or_identity_changes() {
    fixture(PREPARE, |p, state, env| {
        run(p, env);
        run(p, env);
        assert_eq!(builds(state), 1);
        assert_eq!(
            fs::read_to_string(state.join("results")).unwrap(),
            "one\n".repeat(4)
        );
        fs::write(p.dir.path().join("seed/two.txt"), "two\n").unwrap();
        run(p, env);
        assert_eq!(builds(state), 2);
        fs::write(state.join("version"), "v2").unwrap();
        run(p, env);
        assert_eq!(builds(state), 3);
        fs::write(
            p.dir.path().join("build.sh"),
            format!("{BUILD}\necho changed >> \"$1/data\""),
        )
        .unwrap();
        run(p, env);
        assert_eq!(builds(state), 4);
    });
}

/// The files are kept for the program that made them, not for the stand-in that started it.
#[test]
fn prepare_once_behind_a_version_manager_and_again_for_its_next_choice() {
    let manager = super::manager::Manager::new();
    fixture(
        &PREPARE.replace("[sh, build.sh", "[keep, build.sh"),
        |p, state, env| {
            let env = [env, &[("PATH", manager.search.as_str())]].concat();
            for (version, times) in [("1", 1), ("1", 1), ("3", 2)] {
                manager.choose(version);
                run(p, &env);
                assert_eq!(builds(state), times, "version {version}");
            }
        },
    );
}

#[test]
fn a_failed_preparation_never_publishes_partial_files() {
    fixture(PREPARE, |p, state, env| {
        fs::write(state.join("block"), "").unwrap();
        let out = p.run(&["run", "a"], env);
        assert!(!out.status.success() && !state.join("results").exists());
        assert_eq!(builds(state), 1);
        fs::remove_file(state.join("block")).unwrap();
        run(p, env);
        assert_eq!(builds(state), 2);
    });
}

#[test]
fn prepare_cache_never_and_missing_identity_build_fresh_each_time() {
    for recipe in [
        format!("cache: never\n{PREPARE}"),
        PREPARE.replace("cat, 'STATE/version'", "'false'"),
    ] {
        fixture(&recipe, |p, state, env| {
            run(p, env);
            run(p, env);
            assert_eq!(builds(state), 4);
        });
    }
}

#[test]
fn preparation_input_that_moves_during_build_is_not_published() {
    fixture(PREPARE, |p, state, env| {
        fs::write(
            p.dir.path().join("build.sh"),
            format!("{BUILD}\necho changed >> seed/one.txt"),
        )
        .unwrap();
        assert!(!p.run(&["run", "a"], env).status.success());
        assert_eq!(builds(state), 1);
        let folder = p.home.path().join(".fastgate/resources/prepared");
        for key in fs::read_dir(folder).unwrap() {
            let key = key.unwrap().path();
            assert!(
                fs::read_dir(key)
                    .unwrap()
                    .all(|e| !e.unwrap().file_type().unwrap().is_dir()),
                "unpublished data left behind"
            );
        }
        assert!(!state.join("results").exists());
    });
}

#[test]
fn a_damaged_or_missing_seed_is_rebuilt_before_handout() {
    fixture(PREPARE, |p, state, env| {
        run(p, env);
        let key = key_dir(p);
        let file = || published(&key).join("data");
        fs::write(file(), "corrupt").unwrap();
        run(p, env);
        assert_eq!(builds(state), 2);
        fs::remove_file(file()).unwrap();
        run(p, env);
        assert_eq!(builds(state), 3);
        assert_eq!(
            fs::read_to_string(state.join("results")).unwrap(),
            "one\n".repeat(6)
        );
    });
}

#[test]
fn an_unkeyable_file_builder_runs_fresh_without_publishing() {
    let text = PREPARE.replace(
        r#"[sh, build.sh, "{prepared}"]"#,
        r#"[sh, -c, 'cd . && sh build.sh "$FASTGATE_PREPARED"']"#,
    );
    fixture(&text, |p, state, env| {
        run(p, env);
        assert_eq!(builds(state), 2);
    });
}

#[test]
fn changing_the_external_identity_during_preparation_cannot_publish() {
    fixture(PREPARE, |p, state, env| {
        fs::write(
            p.dir.path().join("build.sh"),
            format!("{BUILD}\necho new > \"$STATE/version\""),
        )
        .unwrap();
        assert!(!p.run(&["run", "a"], env).status.success());
        assert!(!state.join("results").exists());
        run(p, env);
        assert_eq!(builds(state), 2);
    });
}

#[test]
fn a_preparation_with_no_file_result_is_never_a_cached_artifact() {
    let text = PREPARE.replace(
        r#"cat "$FASTGATE_PREPARED/data" >> "$EVENTS" && echo dirty > "$FASTGATE_PREPARED/data""#,
        "true",
    );
    fixture(&text, |p, state, env| {
        fs::write(
            p.dir.path().join("build.sh"),
            "echo build >> \"$STATE/events\"",
        )
        .unwrap();
        run(p, env);
        assert_eq!(builds(state), 2);
    });
}

#[test]
fn cancelling_an_active_builder_discards_its_files_and_releases_the_key() {
    use std::net::{TcpListener, TcpStream};
    fixture(PREPARE, |p, state, env| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hold = format!(
            r#"{BUILD}
if test -f "$STATE/wait"; then
    echo partial > "$1/data"
    python3 -c "import socket; assert socket.create_connection(('127.0.0.1',{}),30).recv(1)"
fi
"#,
            addr.port()
        );
        fs::write(p.dir.path().join("build.sh"), hold).unwrap();
        fs::write(state.join("wait"), "").unwrap();
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                let result = p.run(&["run", "a", "--no-cache", "--json"], env);
                let _ = TcpStream::connect(addr);
                result
            });
            let (socket, _) = listener.accept().unwrap();
            let (q, _) = p.json(&["queue", "--json"], env);
            let id = q["queue"]["running"][0]["run"].as_str().unwrap();
            let (stop, out) = p.json(&["queue", "cancel", id, "--json"], env);
            assert!(out.status.success(), "{stop}");
            assert!(!worker.join().unwrap().status.success());
            drop(socket);
        });
        assert!(!state.join("results").exists());
        fs::remove_file(state.join("wait")).unwrap();
        run(p, env);
        assert_eq!(builds(state), 2);
        assert_eq!(
            fs::read_to_string(state.join("results")).unwrap(),
            "one\none\n"
        );
    });
}

#[test]
fn a_killed_builder_leaves_the_generation_unpublished() {
    fixture(PREPARE, |p, state, env| {
        let die = format!(
            r#"{BUILD}
if test -f "$STATE/die"; then
    echo partial > "$1/data"
    kill -KILL "$$"
fi
"#
        );
        fs::write(p.dir.path().join("build.sh"), die).unwrap();
        fs::write(state.join("die"), "").unwrap();
        assert!(!p.run(&["run", "a"], env).status.success());
        fs::remove_file(state.join("die")).unwrap();
        run(p, env);
        assert_eq!(builds(state), 2);
        assert_eq!(
            fs::read_to_string(state.join("results")).unwrap(),
            "one\none\n"
        );
    });
}

#[test]
fn a_link_cannot_turn_an_outside_file_into_a_prepared_result() {
    fixture(PREPARE, |p, state, env| {
        fs::write(
            p.dir.path().join("build.sh"),
            format!("{BUILD}\nln -s \"$STATE/version\" \"$1/link\""),
        )
        .unwrap();
        assert!(!p.run(&["run", "a"], env).status.success());
        assert!(!state.join("results").exists());
        assert_eq!(fs::read_to_string(state.join("version")).unwrap(), "v1");
    });
}

#[test]
fn simultaneous_worktrees_share_one_build_and_get_private_files() {
    fixture(PREPARE, |p, state, env| {
        let tmp = tempfile::tempdir().unwrap();
        let other = tmp.path().join("peer");
        p.git(&["worktree", "add", "-q", "--detach", other.to_str().unwrap()]);
        let args = ["run", "a", "--no-cache", "--json"];
        std::thread::scope(|scope| {
            let left = scope.spawn(|| p.run(&args, env));
            let right = common::fastgate(&other, p.home.path(), &args, env);
            for out in [left.join().unwrap(), right] {
                assert!(
                    out.status.success(),
                    "{}",
                    String::from_utf8_lossy(&out.stdout)
                );
            }
        });
        assert_eq!(builds(state), 1);
        assert_eq!(
            fs::read_to_string(state.join("results")).unwrap(),
            "one\none\n"
        );
    });
}

#[test]
fn lost_publication_record_cannot_break_or_authorize_reuse() {
    fixture(PREPARE, |p, state, env| {
        run(p, env);
        let key = key_dir(p);
        let orphan = published(&key);
        fs::remove_file(key.join("generation.json")).unwrap();
        run(p, env);
        assert_eq!(fs::read_to_string(orphan.join("data")).unwrap(), "one\n");
        assert_eq!(builds(state), 2);
        run(p, env);
        assert_eq!(builds(state), 2);
    });
}

#[test]
fn builder_links_are_never_handed_to_a_worker() {
    for cache in ["", "cache: never\n"] {
        fixture(&format!("{cache}{PREPARE}"), |p, state, env| {
            fs::write(
                p.dir.path().join("build.sh"),
                r#"
set -eu
echo shared > "$1/other"
ln "$1/other" "$1/data"
"#,
            )
            .unwrap();
            let (doc, out) = p.json(&["run", "a", "--json"], env);
            assert!(
                !out.status.success() && !state.join("results").exists(),
                "{doc}"
            );
        });
    }
}

#[test]
fn a_pass_skips_preparation_and_the_named_builder_can_invalidate_it() {
    fixture(PREPARE, |p, state, env| {
        fs::write(p.dir.path().join(".fastgate/boundaries/api.toml"),
            "paths=['client.sh']\nresources=['store']\n[target.a]\nrunner='command'\ncommand=['sh','client.sh']\ncache-inputs='declared'\nreads=['client.sh']").unwrap();
        fs::write(p.dir.path().join("client.sh"), "exit 0").unwrap();
        common::commit(p.dir.path(), "declared seed consumer");
        let args = ["run", "a", "--json"];
        let (doc, out) = p.json(&args, env);
        assert!(out.status.success(), "{doc}");
        common::assert_reused(&p.json(&args, env).0, &["a"]);
        assert_eq!(builds(state), 1);
        assert_eq!(fs::read_to_string(state.join("results")).unwrap(), "one\n");
        fs::write(p.dir.path().join("build.sh"), format!("{BUILD}\nexit 1")).unwrap();
        assert!(!p.run(&args, env).status.success());
        assert_eq!(builds(state), 2);
    });
}

mod evidence;

fn key_dir(p: &Project) -> std::path::PathBuf {
    let cache = p.home.path().join(".fastgate/resources/prepared");
    fs::read_dir(cache).unwrap().next().unwrap().unwrap().path()
}
fn published(key: &Path) -> std::path::PathBuf {
    let record: serde_json::Value =
        serde_json::from_slice(&fs::read(key.join("generation.json")).unwrap()).unwrap();
    key.join(record["generation"].as_str().unwrap())
}

#[test]
fn resource_helpers_change_every_consumers_pass_and_preparation() {
    fixture(PREPARE, |p, state, env| {
        let root = p.dir.path();
        let api = root.join(".fastgate/boundaries/api.toml");
        let targets = fs::read_to_string(&api)
            .unwrap()
            .replace("[target.b]", "[target.b]\nresources=['other']")
            .replace(
                "command=['true']",
                "command=['true']\ncache-inputs='declared'\nreads=['src/check']",
            );
        fs::write(api, targets).unwrap();
        common::write(root, "src/check", "ok");
        fs::copy(
            root.join(".fastgate/resources/store.yaml"),
            root.join(".fastgate/resources/other.yaml"),
        )
        .unwrap();
        let helper = ".fastgate/resources/scripts/deep/hidden.sh";
        let extra = ".fastgate/resources/scripts/common.sh";
        for (n, (path, text)) in [
            (helper, Some("first")),
            (helper, Some("second")),
            (extra, Some("added")),
            (helper, None),
        ]
        .into_iter()
        .enumerate()
        {
            match text {
                Some(body) => common::write(root, path, body),
                None => fs::remove_file(root.join(path)).unwrap(),
            }
            common::commit(root, "helper membership");
            let args = ["run", "a", "b", "--json"];
            let (doc, out) = p.json(&args, env);
            assert!(out.status.success(), "{doc}");
            assert_eq!(builds(state), 2 * (n + 1), "{doc}");
            let (again, out) = p.json(&args, env);
            assert!(out.status.success(), "{again}");
            common::assert_reused(&again, &["a", "b"]);
            assert_eq!(
                fs::read_to_string(state.join("results"))
                    .unwrap()
                    .lines()
                    .count(),
                2 * (n + 1)
            );
        }
    });
}
