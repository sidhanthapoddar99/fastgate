//! A checkout's private comparison evidence never affects reuse.

use super::super::check_reads;
use super::super::whole::{CARGO, CHECK, CUSTOM, NOTE, Project, why};
use crate::common::{commit, target};

/// The home file of a computer that keeps no trace.
const NO_TRACES: &str = "reserve: { disk-floor: 0KiB }\nretention: { max-trace-bytes: 0 }\n";

/// [`CUSTOM`] with a second check `name` of the same command.
fn and_beside(name: &str) -> String {
    format!("{CUSTOM}  {name}: {{ type: test, run: [sh, note], reads: [] }}\n")
}

#[test]
fn losing_the_indexes_costs_detail_only_and_a_repeat_hit_writes_no_trace() {
    let project = Project::custom(CUSTOM);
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
    let detail = &target(&report, CHECK)["cache"]["changed_ignored"];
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
    let project = Project::custom(CUSTOM);
    project.write(".gitignore", "/target\n/gen/\n");
    project.write("gen/public", "ordinary");
    commit(project.root(), "count ignored data");
    invoke(&project, CHECK, TOKEN, 0);
    let name = format!("gen/{TOKEN}.txt");
    project.write(&name, "first");
    let added = invoke(&project, CHECK, TOKEN, 0);
    project.write(&name, "edit");
    let changed = invoke(&project, CHECK, TOKEN, 0);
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
    let removed = invoke(&project, CHECK, "replacement-token-5781002", 0);
    for report in [&added, &changed] {
        let diff = &target(report, CHECK)["cache"]["changed_ignored"];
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
    assert_removal(&project, &removed, TOKEN);
}

#[test]
fn a_hit_after_pruning_notes_and_indexes_leaves_the_slot_empty() {
    let project = Project::custom(CUSTOM);
    project.write(".gitignore", "/target\n/gen/\n");
    project.write("gen/test.txt", "data");
    commit(project.root(), "ignored data");
    let home = project.sample.home.path().join("fastgate");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("fastgate.yaml"), NO_TRACES).unwrap();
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
    let project = Project::custom(&and_beside("second"));
    project.write(".gitignore", "/target\n/gen/\n");
    project.write("gen/test.txt", "data");
    commit(project.root(), "two targets sharing ignored inputs");
    let run = || {
        let (report, output) = project.sample.json(&["run", CHECK, "app.second"]);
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
fn declared_creation_after_rotation_cannot_name_a_later_removal() {
    const TOKEN: &str = "first-test-token-7272";
    for evict in ["none", "index", "all"] {
        let reads = CUSTOM.replace("reads: []", "reads: ['gen/**']");
        let project = Project::custom(&format!("{reads}    writes: [gen/made.txt]\n"));
        project.write(".gitignore", "/target\n/gen/\n");
        let name = format!("gen/{TOKEN}.txt");
        project.write(&name, "unchanged");
        commit(project.root(), "protected ignored name");
        let green = |token: &str| {
            let out = project
                .sample
                .kept_command()
                .env("GITHUB_TOKEN", token)
                .args(["run", "--json", CHECK])
                .output()
                .unwrap();
            let (report, code) = crate::common::document(&out);
            assert_eq!(code, 0);
            assert!(!report.to_string().contains(TOKEN));
            report
        };
        let invoke = |token: &str| {
            let report = green(token);
            assert!(why(&report).contains("was stored"), "{evict}: {report}");
            report
        };
        let home = project.sample.home.path().join("fastgate");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("fastgate.yaml"), NO_TRACES).unwrap();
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
            &format!("{NOTE}[ -e gen/made.txt ] || printf made > gen/made.txt\n"),
        );
        commit(project.root(), "a declared creation");
        // The run that makes a file which the check reads keeps no pass, and the next one does.
        green("next-test-token-3838");
        assert!(project.root().join("gen/made.txt").exists());
        invoke("next-test-token-3838");
        std::fs::remove_file(project.root().join(&name)).unwrap();
        let removed = invoke("next-test-token-3838");
        assert_removal(&project, &removed, TOKEN);
    }
}

fn invoke(project: &Project, name: &str, token: &str, expected: i32) -> serde_json::Value {
    let out = project
        .sample
        .kept_command()
        .env("GITHUB_TOKEN", token)
        .args(["run", "--json", name])
        .output()
        .unwrap();
    let (report, code) = crate::common::document(&out);
    assert_eq!(code, expected);
    assert!(!report.to_string().contains(token));
    report
}

fn assert_removal(project: &Project, report: &serde_json::Value, old: &str) {
    assert!(!report.to_string().contains(old));
    let detail = &target(report, CHECK)["cache"]["changed_ignored"];
    assert_eq!(detail["removed"], 1, "{detail}");
    assert_eq!(detail["paths"], serde_json::json!([]));
    let id = report["run_id"].as_str().unwrap();
    for args in [
        vec!["why", CHECK],
        vec!["why", CHECK, "--json"],
        vec!["why", CHECK, "--run", id],
        vec!["why", CHECK, "--run", id, "--json"],
    ] {
        let out = project.sample.kept_command().args(args).output().unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(out.status.success() && text.contains("removed") && !text.contains(old));
    }
}

#[test]
fn an_existing_note_in_a_second_target_cannot_name_a_later_removal() {
    let project = Project::custom(&and_beside("a"));
    project.write(".gitignore", "/target\n/gen/\n");
    project.write("gen/public", "ordinary");
    commit(project.root(), "shared inputs");
    project.fresh("existing note");
    let token = "old-private-file-430";
    let name = format!("gen/{token}.txt");
    project.write(&name, "first");
    invoke(&project, "app.a", token, 0);
    let live = invoke(&project, CHECK, "next-secret-430", 0);
    assert_eq!(
        target(&live, CHECK)["cache"]["changed_ignored"]["paths"][0]["path"],
        name
    );
    std::fs::remove_file(project.root().join(name)).unwrap();
    assert_removal(
        &project,
        &invoke(&project, CHECK, "next-secret-430", 0),
        token,
    );
}

#[test]
fn a_failed_attempt_then_rotation_cannot_name_a_later_removal() {
    let project = Project::custom(CUSTOM);
    project.write(".gitignore", "/target\n/gen/\n");
    project.write("note", &format!("{NOTE}test ! -f 'GIT/stop'\n"));
    project.write("gen/public", "ordinary");
    commit(project.root(), "ignored inputs");
    project.fresh("baseline");
    let token = "old-private-file-518";
    let name = format!("gen/{token}.txt");
    project.write(&name, "first");
    let stop = project.git.join("stop");
    std::fs::write(&stop, "").unwrap();
    let failed = invoke(&project, CHECK, token, 1);
    assert_eq!(
        target(&failed, CHECK)["cache"]["changed_ignored"]["protected"],
        1
    );
    std::fs::remove_file(stop).unwrap();
    let retry = invoke(&project, CHECK, "next-secret-518", 0);
    assert_eq!(
        target(&retry, CHECK)["cache"]["changed_ignored"]["paths"][0]["path"],
        name
    );
    std::fs::remove_file(project.root().join(name)).unwrap();
    assert_removal(
        &project,
        &invoke(&project, CHECK, "next-secret-518", 0),
        token,
    );
}

#[test]
fn protected_unwatched_names_are_counted_on_a_miss_and_a_hit() {
    let project = Project::cargo(CARGO).in_app();
    let token = "private-test-4821";
    project.write(".gitignore", "target/\n/*.json\n");
    project.write(&format!("{token}.json"), "private");
    project.write("visible.json", "ordinary");
    for state in ["fresh", "reused"] {
        let report = invoke(&project, CHECK, token, 0);
        let note = &target(&report, CHECK)["cache"];
        assert_eq!(note["state"], state, "{note}");
        assert_eq!(note["protected_unwatched"], 1);
        assert!(
            note["unwatched"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p == "visible.json")
        );
        assert!(note.get("changed_ignored").is_none());
        let cache = project.sample.home.path().join("fastgate/cache");
        let notes = check_reads::files(&cache);
        let mut saved = notes
            .iter()
            .filter(|(name, _)| name.contains("stat-") && name.ends_with(".json"))
            .map(|(_, bytes)| String::from_utf8_lossy(bytes))
            .filter(|text| text.contains("protected_unwatched"))
            .peekable();
        assert!(saved.peek().is_some());
        assert!(saved.all(|text| !text.contains(token)));
        let id = report["run_id"].as_str().unwrap();
        for args in [
            vec!["why", CHECK],
            vec!["why", CHECK, "--json"],
            vec!["why", CHECK, "--run", id],
            vec!["why", CHECK, "--run", id, "--json"],
        ] {
            let out = project.sample.kept_command().args(args).output().unwrap();
            let text = String::from_utf8(out.stdout).unwrap();
            assert!(out.status.success() && !text.contains(token));
            assert!(
                text.contains("visible.json") && text.contains("protected"),
                "{text}"
            );
        }
    }
}
