//! What a removal must leave alone: what is newer than it, what lies outside the home, and a project
//! that is only made to look temporary. And a daily removal that fails.

use super::{DAY, Machine, names, run};
use crate::common::{code, stderr, stdout};
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::Path;
use std::time::{Duration, SystemTime};

/// Makes the removal of `project` one that began so many minutes ago and was stopped, after it
/// moved this much.
fn stopped(m: &Machine, project: &str, minutes: u64, moved: &[&str]) {
    let folder = m.claimed("removed", project);
    fs::remove_file(folder.join("file")).expect("rm");
    for name in moved {
        fs::create_dir(folder.join(name)).expect("mkdir");
    }
    let claim = fs::File::options()
        .append(true)
        .open(folder.join(".project-id"));
    let began = SystemTime::now() - Duration::from_secs(minutes * 60);
    claim.expect("claim").set_modified(began).expect("a time");
}

#[test]
fn a_stopped_removal_takes_nothing_that_came_after_it() {
    let m = Machine::new();
    // Three runs: one that ended before the removal began, one that went on then, and a later one.
    let half_past = |id: &str, seconds: i64| {
        let mut run = run("half", "/code/half", id, 0);
        run.started_ms -= seconds * 1000;
        run
    };
    m.sample.keep(&[
        half_past("eeee00000001", 700),
        half_past("eeee00000002", 610),
        half_past("eeee00000003", 300),
    ]);
    let builds = m.claimed("cache", "half");
    stopped(&m, "half", 10, &["logs-0"]);

    let done = m.json(&["projects", "remove", "trial-old", "--apply"]);
    assert_eq!(done["finished"], json!(["half"]));
    assert!(
        !m.folder("removed", "half").exists(),
        "what it had moved is gone"
    );
    assert!(builds.join("file").exists(), "it moves nothing new");
    let list = m.json(&["projects"]);
    assert_eq!(list["projects"][0]["project"], "half");
    assert_eq!(list["projects"][0]["runs"], 2, "{list}");

    // Asked for by name, all of it goes.
    m.json(&["projects", "remove", "half", "--apply"]);
    assert_eq!(m.listed(), json!(["trial-new", "shop"]));
    assert!(!builds.exists());
}

#[test]
fn a_run_that_is_not_in_the_queue_keeps_its_project() {
    let m = Machine::new();
    let logs = m.claimed("logs", "shop").join("logs");
    fs::create_dir(&logs).expect("mkdir");
    // As a run or a gate leaves it at its start: this test's own process stands for it.
    let (pid, birth) = fastgate_link::this_process().expect("a process");
    let started = |birth: u64| {
        let note = json!({"command": "run", "started_ms": 1, "process": [pid, birth]});
        fs::write(logs.join("started-0011223344556677.json"), note.to_string()).expect("note");
    };
    started(birth);
    let out = m.ask(&["projects", "remove", "shop", "--apply"]);
    assert_eq!(code(&out), 3, "{}", stdout(&out));
    assert!(stderr(&out).contains("shop is active"), "{}", stderr(&out));
    started(birth + 1);
    m.json(&["projects", "remove", "shop", "--apply"]);
}

#[test]
fn a_variable_makes_no_project_temporary() {
    let m = Machine::new();
    let home = env!("CARGO_TARGET_TMPDIR");
    let env = [("HOME", home), ("TMPDIR", "/code")];
    let out = m
        .sample
        .run_env(&["projects", "remove", "--temporary", "--json"], &env);
    let doc = serde_json::from_slice(&out.stdout).expect("a document");
    assert_eq!(names(&doc, "projects"), json!(["trial-new", "trial-old"]));
}

#[test]
fn a_link_in_the_place_of_a_moved_folder_is_not_followed() {
    let m = Machine::new();
    let outside = tempfile::tempdir().expect("temp");
    let kept = outside.path().join("kept/file");
    fs::create_dir(kept.parent().expect("parent")).expect("mkdir");
    fs::write(&kept, "x").expect("file");
    fs::write(outside.path().join(".project-id"), "shop\n").expect("claim");
    let link = m.folder("removed", "shop");
    fs::create_dir(link.parent().expect("parent")).expect("mkdir");
    symlink(outside.path(), &link).expect("link");

    for project in ["trial-old", "shop"] {
        let out = m.ask(&["projects", "remove", project, "--apply"]);
        assert_eq!(code(&out), 3, "{}", stdout(&out));
        assert!(stderr(&out).contains("a link"), "{}", stderr(&out));
    }
    assert!(kept.exists() && outside.path().join(".project-id").exists());
    // The link stops no other project's removal, and its own keeps every row.
    assert_eq!(m.listed(), json!(["trial-new", "shop"]));
}

/// Moves the home's cache to another disk, where there is one here that anyone may write to. A link
/// stands for the mount that only the superuser can make, and a run refuses a link there.
fn on_another_disk(cache: &Path) -> tempfile::TempDir {
    let disk = |path: &Path| path.metadata().map(|it| it.dev()).ok();
    let here = disk(cache);
    let places = ["/dev/shm", "/tmp", env!("CARGO_TARGET_TMPDIR")].map(Path::new);
    let other = places
        .iter()
        .find(|it| disk(it).is_some_and(|it| Some(it) != here));
    let other = tempfile::tempdir_in(other.unwrap_or(&places[2])).expect("a folder");
    copied(cache, other.path());
    fs::remove_dir_all(cache).expect("rm");
    symlink(other.path().join("cache"), cache).expect("link");
    other
}

fn copied(folder: &Path, to: &Path) {
    let mut copy = std::process::Command::new("cp");
    let copy = copy.arg("-pR").arg(folder).arg(to).status();
    assert!(copy.expect("cp").success());
}

/// Which passes a deletion has reached when it is stopped is chance, and one can cancel another. So
/// all of them must be out of use before the first one is deleted.
#[test]
fn a_removal_that_is_stopped_on_another_disk_leaves_no_pass_in_use() {
    let m = Machine::new();
    let reused = || {
        let env = [
            ("HOME", env!("CARGO_TARGET_TMPDIR")),
            ("PATH", "/usr/bin:/bin"),
        ];
        let out = m
            .sample
            .run_env(&["run", "--cache", "api.unit", "--json"], &env);
        let doc: Value = serde_json::from_slice(&out.stdout).expect("a document");
        assert_eq!(doc["ok"], true, "{doc}");
        !doc["targets"][0]["reused"].is_null()
    };
    crate::common::commit(m.sample.dir.path(), "Record the config");
    assert!(!reused());
    assert!(reused());
    let cache = m.sample.home.path().join("fastgate/cache");
    let disk = on_another_disk(&cache);
    // So much that the deletion takes a while. Its first folder says when that began.
    let builds = m.folder("cache", "ours").join("builds");
    for file in 0..20_000 {
        let folder = builds.join((file / 500).to_string());
        if file % 500 == 0 {
            fs::create_dir_all(&folder).expect("mkdir");
        }
        fs::write(folder.join(file.to_string()), "").expect("file");
    }
    let whole = || fs::read_dir(&builds).is_ok_and(|all| all.count() == 40);
    let mut removal = m.sample.command();
    let words = ["projects", "remove", "ours", "--apply"];
    let mut removal = removal.args(words).spawn().expect("a removal");
    while whole() && removal.try_wait().expect("asked").is_none() {}
    removal.kill().expect("stopped");
    removal.wait().expect("ended");
    assert!(m.folder("removed", "ours").exists(), "it was not stopped");

    fs::remove_file(&cache).expect("unlinked");
    copied(&disk.path().join("cache"), cache.parent().expect("parent"));
    assert!(!reused(), "an old pass is still in use");

    // The next removal deletes the leftover, and the new pass stays.
    let left = || {
        let cache = fs::read_dir(&cache).expect("listed");
        let names = cache.map(|it| it.expect("entry").file_name().into_string().expect("text"));
        names.filter(|name| name.starts_with('.')).count()
    };
    assert_eq!(left(), 1);
    let done = m.json(&["projects", "remove", "shop", "--apply"]);
    assert_eq!(done["finished"], json!(["ours"]));
    assert_eq!(left(), 0);
    assert!(reused());
}

#[test]
fn a_folder_that_lies_on_another_disk_by_a_link_still_goes_and_nothing_beside_it() {
    let m = Machine::new();
    let builds = m.claimed("cache", "trial-old");
    let other = m.claimed("cache", "shop");
    let disk = on_another_disk(builds.parent().expect("parent"));

    m.json(&["projects", "remove", "trial-old", "--apply"]);
    assert_eq!(m.listed(), json!(["trial-new", "shop"]));
    assert!(other.join("file").exists());
    let left = fs::read_dir(disk.path().join("cache")).expect("listed");
    assert_eq!(left.count(), 1, "only the other project's folder is left");
}

#[test]
fn a_daily_removal_that_fails_is_said_once_a_day_and_stops_no_other() {
    let m = Machine::new();
    m.sample
        .keep(&[run("trial-z", "/tmp/made-up/z", "dddd00000004", 9 * DAY)]);
    // A link stands where its folders would be moved to.
    let elsewhere = tempfile::tempdir().expect("temp");
    fs::write(elsewhere.path().join(".project-id"), "trial-old\n").expect("claim");
    let place = m.folder("removed", "trial-old");
    fs::create_dir(place.parent().expect("parent")).expect("mkdir");
    symlink(elsewhere.path(), &place).expect("link");
    let first = m.ask(&["run", "api.unit"]);
    assert_eq!(code(&first), 0, "{}", stderr(&first));
    let said = stderr(&first);
    let lines: Vec<&str> = said
        .lines()
        .filter(|l| l.contains("temporary projects"))
        .collect();
    let [went, failed] = lines.as_slice() else {
        panic!("{said}");
    };
    assert!(
        went.contains("trial-z") && !went.contains("trial-old"),
        "{said}"
    );
    assert!(
        failed.contains("could not") && failed.contains("trial-old"),
        "{said}"
    );
    assert_eq!(
        m.listed(),
        json!(["ours", "trial-new", "trial-old", "shop"])
    );

    let second = m.ask(&["run", "api.unit"]);
    assert!(
        !stderr(&second).contains("temporary projects"),
        "{}",
        stderr(&second)
    );
}
