//! A run over a change selects a target whose test database the change builds or serves, though
//! the target's own boundary holds none of the database's files, and its pass rests on them.

use super::Starter;
use super::target::{Project, cache, dir_of};
use crate::common::{assert_json_exit, commit, target};
use serde_json::Value;

/// The target `db` in a lane of its own that holds only its source. The lane of `plain` holds every
/// file, so without the database the change would select `plain` alone. Each template build adds a
/// line to `builds`.
fn narrow(project: &Project) -> std::path::PathBuf {
    let builds = project.sample.home.path().join("builds");
    project.configure(
        "[target.db]\nboundary = 'fixture'",
        "[boundary.lane-db]\npaths = ['src/**']\n\n[target.db]\nboundary = 'lane-db'",
    );
    project.configure("inputs = [\"m.sql\"]", "inputs = [\"m.sql\", \"seed.sql\"]");
    let env = "env = { APP_URL = \"{url}\" }";
    let hook = "after-copy = { command = [\"sh\", \"hook.sh\"] }";
    project.configure(env, &format!("{env}\n{hook}"));
    project.write("seed.sql", "-- one\n");
    project.write("hook.sh", "true\n");
    project.write(
        "build.sh",
        &format!("echo built >> '{}'\n", builds.display()),
    );
    commit(dir_of(project), "a narrow lane, a seed and a hook");
    builds
}

fn changed(project: &Project) -> (Value, Option<i32>) {
    let mut command = project.command(&["run", "--changed", "HEAD", "--json"]);
    let out = command.output().unwrap();
    let code = out.status.code();
    let report = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        let err = String::from_utf8_lossy(&out.stderr);
        panic!("{e}: {err}")
    });
    (report, code)
}

#[test]
fn a_change_to_what_builds_or_serves_the_database_runs_its_target() {
    let project = Project::new();
    let builds = narrow(&project);
    let count = || std::fs::read_to_string(&builds).unwrap().lines().count();
    let mut all = project.command(&["run", "db", "plain", "--json"]);
    assert_json_exit(&all.output().unwrap(), 0);
    assert_eq!(project.ran(), ["a", "b"]);
    assert_eq!(count(), 1);
    for (what, file, text, built) in [
        ("the seed", "seed.sql", "-- two\n", 2),
        ("the hook's script", "hook.sh", "true # 2\n", 2),
    ] {
        project.write(file, text);
        let (report, code) = changed(&project);
        assert_eq!(code, Some(0), "{what}: {report}");
        assert_eq!(project.ran(), ["a", "b"], "{what}: {report}");
        assert_eq!(count(), built, "{what}: a hook builds no template");
        let (report, code) = changed(&project);
        assert_eq!(code, Some(0), "{what}: {report}");
        assert_eq!(cache(&report, "db"), "reused", "{what}: {report}");
        assert_eq!(project.ran(), [""; 0], "{what}");
        commit(dir_of(&project), what);
    }
    std::fs::remove_file(dir_of(&project).join("hook.sh")).unwrap();
    let (report, code) = changed(&project);
    assert_ne!(
        code,
        Some(0),
        "a removed hook script fails the run: {report}"
    );
    let row = target(&report, "db");
    assert_ne!(cache(&report, "db"), "reused", "{row}");
    assert_eq!(project.ran(), [""; 0], "no case runs without its hook");
}

#[test]
fn a_migration_changed_while_the_cases_run_keeps_no_pass() {
    let project = Project::new();
    let hold = project.seen.join("hold");
    std::fs::write(&hold, "").unwrap();
    let mut command = project.command(&["run", "db"]);
    let mut starter = Starter::spawn(&mut command, dir_of(&project));
    starter.wait_for(&project.seen.join("a"), "a case to run");
    let first = std::fs::read_to_string(dir_of(&project).join("m.sql")).unwrap();
    project.write("m.sql", "-- changed while the cases ran");
    std::fs::remove_file(&hold).unwrap();
    assert!(starter.finish().status.success());
    project.ran();
    // A pass kept under either state would answer one of these runs: the first with the state
    // after the change, the second with the state before it.
    for text in ["-- changed while the cases ran", first.as_str()] {
        project.write("m.sql", text);
        let mut again = project.command(&["run", "db", "--json"]);
        let report = assert_json_exit(&again.output().unwrap(), 0);
        assert_eq!(cache(&report, "db"), "fresh", "{text}: {report}");
        assert_eq!(project.ran(), ["a", "b"], "{text}");
    }
}

/// The run of the change, limited to `names`.
fn changed_in(project: &Project, names: &[&str]) -> Value {
    let mut args = vec!["run"];
    args.extend(names);
    args.extend(["--changed", "HEAD", "--json"]);
    let out = project.command(&args).output().unwrap();
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        let err = String::from_utf8_lossy(&out.stderr);
        panic!("{e}: {err}")
    })
}

fn names(report: &Value) -> Vec<&str> {
    let rows = report["targets"].as_array().into_iter().flatten();
    rows.filter_map(|row| row["name"].as_str()).collect()
}

/// An opt-in target runs only when named, and then also for a change that only builds or serves its
/// database, by its own name or by its boundary's.
#[test]
fn a_named_opt_in_target_runs_for_a_change_to_its_database() {
    let project = Project::new();
    narrow(&project);
    let lane = "[target.db]\nboundary = 'lane-db'";
    project.configure(lane, &format!("{lane}\nselection = 'opt-in'"));
    commit(dir_of(&project), "the database's target is opt-in");
    project.write("seed.sql", "-- two\n");
    let report = changed_in(&project, &[]);
    assert!(!names(&report).contains(&"db"), "automatic: {report}");
    assert_eq!(project.ran(), [""; 0]);
    let report = changed_in(&project, &["db"]);
    assert_eq!(names(&report), ["db"], "{report}");
    assert_eq!(project.ran(), ["a", "b"], "{report}");
    let report = changed_in(&project, &["lane-db"]);
    assert_eq!(names(&report), ["db"], "{report}");
    assert_eq!(cache(&report, "db"), "reused", "{report}");
    // A change that neither the target's lane nor its database holds leaves it out.
    commit(dir_of(&project), "the seed");
    project.write("other.txt", "one\n");
    let report = changed_in(&project, &["db"]);
    assert!(names(&report).is_empty(), "{report}");
    assert_eq!(project.ran(), [""; 0]);
}
