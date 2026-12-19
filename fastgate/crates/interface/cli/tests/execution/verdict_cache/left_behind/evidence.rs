//! A checkout's private comparison evidence never affects reuse.

use super::super::check_reads;
use super::{COMMAND, Project, commit, target};

#[test]
fn losing_the_indexes_costs_detail_only_and_a_repeat_hit_writes_no_trace() {
    let project = Project::command(COMMAND);
    project.write(".gitignore", "/target\n/gen/\n");
    project.write("gen/a.txt", "old");
    commit(project.root(), "ignored data");
    let first = project.fresh("baseline");
    let cache = project.sample.home.path().join("fastgate/cache");
    let indexes = || {
        check_reads::files(&cache)
            .into_keys()
            .filter(|name| name.ends_with(".idx"))
            .collect::<Vec<_>>()
    };
    let saved = indexes();
    assert!(!saved.is_empty());
    for name in &saved {
        std::fs::remove_file(cache.join(name)).unwrap();
    }
    project.reused("trace eviction cannot invalidate the pass");
    assert!(
        indexes().len() < saved.len(),
        "a hit wrote the comparison trace"
    );
    project.write("gen/a.txt", "changed");
    let report = project.fresh_once("eviction cannot hide an edit");
    let detail = &target(&report, "t")["cache"]["changed_ignored"];
    assert_eq!(
        detail,
        &serde_json::json!({
            "origin": first["run_id"], "partial": true, "paths": []
        })
    );
}

#[test]
fn ignored_names_remain_private_after_rotating_a_secret() {
    const TOKEN: &str = "old-token-1638abcdef";
    let project = Project::command(COMMAND);
    project.write(".gitignore", "/target\n/gen/\n");
    project.write("gen/public", "ordinary");
    commit(project.root(), "count ignored data");
    let invoke = |token: &str| {
        let out = project
            .sample
            .kept_command()
            .env("GITHUB_TOKEN", token)
            .args(["run", "--json", "t"])
            .output()
            .unwrap();
        let (report, code) = crate::common::document(&out);
        assert_eq!(code, 0, "{report}");
        assert!(!report.to_string().contains(TOKEN));
        report
    };
    invoke(TOKEN);
    let name = format!("gen/{TOKEN}.txt");
    project.write(&name, "first");
    let added = invoke(TOKEN);
    project.write(&name, "edit");
    let changed = invoke("rotated-4729");
    let cache = project.sample.home.path().join("fastgate/cache");
    let private = check_reads::files(&cache);
    let leaks = private
        .iter()
        .filter(|(name, bytes)| {
            name.ends_with(".idx")
                && bytes.get(64) == Some(&b'\n')
                && String::from_utf8_lossy(bytes).contains(TOKEN)
        })
        .count();
    assert_eq!(leaks, 0, "an ignored trace stored the literal name");
    std::fs::remove_file(project.root().join(name)).unwrap();
    let removed = invoke("replacement-token-5781002");
    for report in [&added, &changed, &removed] {
        let diff = &target(report, "t")["cache"]["changed_ignored"];
        assert_eq!(diff["paths"], serde_json::json!([]), "{diff}");
        assert_eq!(diff["protected"], 1, "{diff}");
    }
    let stored = check_reads::files(&cache);
    assert!(
        stored
            .iter()
            .filter(|(name, _)| name.contains("stat-"))
            .all(|(_, data)| !String::from_utf8_lossy(data).contains(TOKEN))
    );
    let id = removed["run_id"].as_str().unwrap();
    for args in [
        vec!["why", "t"],
        vec!["why", "t", "--json"],
        vec!["why", "t", "--run", id],
        vec!["why", "t", "--run", id, "--json"],
    ] {
        let out = project.sample.kept_command().args(args).output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(out.status.success() && text.contains("protected") && !text.contains(TOKEN));
    }
}

#[test]
fn a_hit_after_pruning_notes_and_indexes_leaves_the_slot_empty() {
    let project = Project::command(COMMAND);
    project.write(".gitignore", "/target\n/gen/\n");
    project.write("gen/test.txt", "data");
    commit(project.root(), "ignored data");
    let home = project.sample.home.path().join("fastgate");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(
        home.join("fastgate.toml"),
        "[retention]\nmax-trace-bytes = 0\n",
    )
    .unwrap();
    project.fresh("initial pass");
    let files = || check_reads::files(&home.join("cache"));
    let traces = || {
        files()
            .into_iter()
            .filter(|(name, bytes)| name.ends_with(".idx") && bytes.get(64) == Some(&b'\n'))
            .count()
    };
    assert_eq!(traces(), 1);
    let (report, output) = project.sample.json(&["cache", "prune", "--apply"]);
    assert!(output.status.success(), "{report}");
    assert!(
        !files()
            .keys()
            .any(|path| path.contains("stat-") || path.ends_with(".idx"))
    );
    project.reused("a hit does not write the evidence back");
    assert_eq!(traces(), 0);
}

#[test]
fn only_the_worker_that_keeps_the_miss_reads_each_trace() {
    use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
    use std::mem::MaybeUninit;
    let project = Project::command(&format!(
        "{COMMAND}{}",
        COMMAND.replace("target.t", "target.second")
    ));
    project.write(".gitignore", "/target\n/gen/\n");
    project.write("gen/test.txt", "data");
    commit(project.root(), "two targets sharing ignored inputs");
    let run = || {
        let (report, output) = project.sample.json(&["run", "t", "second"]);
        assert!(output.status.success(), "{report}");
        report
    };
    run();
    let root = project.sample.home.path().join("fastgate/cache");
    let slots = check_reads::files(&root)
        .into_iter()
        .filter(|(name, bytes)| name.ends_with(".idx") && bytes.get(64) == Some(&b'\n'));
    let watches: Vec<_> = slots
        .map(|(name, _)| {
            let fd = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK).unwrap();
            // Interleave close events so consecutive opens cannot coalesce.
            inotify::add_watch(
                &fd,
                root.join(name),
                WatchFlags::OPEN | WatchFlags::CLOSE_NOWRITE,
            )
            .unwrap();
            fd
        })
        .collect();
    assert_eq!(watches.len(), 2);
    project.write("gen/test.txt", "edit");
    let report = run();
    for fd in watches {
        let mut buf = [MaybeUninit::uninit(); 1024];
        let mut reader = inotify::Reader::new(fd, &mut buf);
        let mut opens = 0;
        while let Ok(event) = reader.next() {
            opens += usize::from(event.events().contains(ReadFlags::OPEN));
        }
        assert_eq!(opens, 1, "{report}");
    }
}

#[test]
fn declared_creation_after_rotation_cannot_republish_the_old_name() {
    const TOKEN: &str = "first-test-token-7272";
    for evict in ["none", "index", "all"] {
        let project = Project::command(&format!(
            "include = ['gen/**']\n{COMMAND}rewrites = ['gen/made.txt']\n"
        ));
        project.write(".gitignore", "/target\n/gen/\n");
        let name = format!("gen/{TOKEN}.txt");
        project.write(&name, "unchanged");
        commit(project.root(), "protected ignored name");
        let invoke = |token: &str| {
            let out = project
                .sample
                .kept_command()
                .env("GITHUB_TOKEN", token)
                .args(["run", "--json", "t"])
                .output()
                .unwrap();
            let (report, code) = crate::common::document(&out);
            assert_eq!(code, 0);
            assert!(!report.to_string().contains(TOKEN));
            assert!(super::why(&report).contains("was stored"));
            report
        };
        let home = project.sample.home.path().join("fastgate");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("fastgate.toml"),
            "[retention]\nmax-trace-bytes = 0\n",
        )
        .unwrap();
        invoke(TOKEN);
        let cache = project.sample.home.path().join("fastgate/cache");
        let traces = || {
            check_reads::files(&cache)
                .into_iter()
                .filter(|(path, data)| path.ends_with(".idx") && data.get(64) == Some(&b'\n'))
        };
        if evict == "all" {
            let output = project
                .sample
                .kept_command()
                .args(["cache", "prune", "--apply", "--json"])
                .output()
                .unwrap();
            assert!(output.status.success());
            assert_eq!(
                traces().count(),
                0,
                "{}",
                String::from_utf8_lossy(&output.stdout)
            );
            assert!(
                !check_reads::files(&cache)
                    .keys()
                    .any(|name| name.contains("stat-") && name.ends_with(".json"))
            );
        } else if evict == "index" {
            for (path, _) in traces() {
                std::fs::remove_file(cache.join(path)).unwrap();
            }
        }
        project.write(
            "note",
            &format!(
                "{}[ -e gen/made.txt ] || printf made > gen/made.txt\n",
                super::NOTE
            ),
        );
        commit(project.root(), "a declared creation");
        invoke("next-test-token-3838");
        assert!(project.root().join("gen/made.txt").exists());
        assert!(
            traces().all(|(_, bytes)| !String::from_utf8_lossy(&bytes).contains(TOKEN)),
            "replacement exposed the old name (evicted={evict})"
        );
        std::fs::remove_file(project.root().join(&name)).unwrap();
        let removed = invoke("next-test-token-3838");
        assert_eq!(
            target(&removed, "t")["cache"]["changed_ignored"]["protected"],
            1
        );
        let id = removed["run_id"].as_str().unwrap();
        for args in [
            vec!["why", "t"],
            vec!["why", "t", "--json"],
            vec!["why", "t", "--run", id],
            vec!["why", "t", "--run", id, "--json"],
        ] {
            let out = project.sample.kept_command().args(args).output().unwrap();
            assert!(out.status.success() && !String::from_utf8_lossy(&out.stdout).contains(TOKEN));
        }
    }
}
