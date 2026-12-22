//! Only a successful, owned stop can release the worker's registration.
use super::*;
use std::fs;
use std::path::Path;

fn fixture(check: impl FnOnce(&Project, &Path, &[(&str, &str)])) {
    let storage = tempfile::tempdir().unwrap();
    let path = storage.path();
    let service = format!(
        r#"inputs: [start.sh, stop.sh]
start:
  - run: [sh, start.sh]
    env:
      STORE: '{}'
stop:
  - run: [sh, stop.sh]
    env:
      STORE: '{}'
"#,
        path.display(),
        path.display()
    );
    let p = Project::new(&[
        ("fastgate.toml", ""),
        (
            "start.sh",
            r#"set -eu
echo "$FASTGATE_ID" > "$STORE/owner"
printf "OWNER=%s\n" "$FASTGATE_ID" > "$FASTGATE_ENV"
echo start >> "$STORE/events"
test ! -f "$STORE/partial"
"#,
        ),
        (
            "stop.sh",
            r#"set -eu
test -f "$STORE/owner" || exit 0
test "$(cat "$STORE/owner")" = "$FASTGATE_ID"
test ! -f "$STORE/blocked"
rm "$STORE/owner"
echo stop >> "$STORE/events"
"#,
        ),
        (
            "client.sh",
            &format!(
                "set -eu\ntest \"$OWNER\" = \"$(cat '{}/owner')\"\necho test >> '{}/events'\n",
                path.display(),
                path.display()
            ),
        ),
        (".fastgate/resources/store.yaml", &service),
        (
            ".fastgate/boundaries/api.toml",
            "paths=['client.sh']\nresources=['store']\n[target.leaf]\nrunner='command'\ncommand=['sh','client.sh']\ncache-inputs='declared'\nreads=['client.sh']",
        ),
    ]);
    common::commit(p.dir.path(), "owned store");
    container_memory(&p, LIGHT_SERVICE);
    let runtime = common::fixture::runtime();
    let scratch = common::scratch_runtime(runtime.path());
    let env = [
        ("MISE_OFFLINE", "1"),
        ("FASTGATE_PRIVATE_QUEUE", runtime.path().to_str().unwrap()),
        ("FG_TEST_RUNTIME", scratch.to_str().unwrap()),
    ];
    check(&p, path, &env);
}

const RUN: &[&str] = &["run", "leaf", "--json"];
const GC: &[&str] = &["resources", "gc", "--json"];

#[test]
fn stop_releases_the_instance_and_a_reused_pass_needs_no_new_copy() {
    fixture(|p, path, env| {
        let (first, out) = p.json(RUN, env);
        assert!(out.status.success(), "{first:#}");
        assert!(!path.join("owner").exists());
        let (second, out) = p.json(RUN, env);
        assert!(out.status.success(), "{second:#}");
        common::assert_reused(&second, &["leaf"]);
        assert_eq!(
            fs::read_to_string(path.join("events")).unwrap(),
            "start\ntest\nstop\n"
        );
    });
}

#[test]
fn a_partial_start_also_gets_its_stop() {
    fixture(|p, path, env| {
        fs::write(path.join("partial"), "").unwrap();
        assert!(!p.run(RUN, env).status.success());
        assert_eq!(
            fs::read_to_string(path.join("events")).unwrap(),
            "start\nstop\n"
        );
    });
}

#[test]
fn failed_stop_keeps_the_charge_and_recovery_rejects_changed_code_and_foreign_owners() {
    fixture(|p, path, env| {
        fs::write(path.join("blocked"), "").unwrap();
        assert!(!p.run(RUN, env).status.success());
        let owner = fs::read_to_string(path.join("owner")).unwrap();
        let (status, out) = p.json(&["resources", "status", "--json"], env);
        assert!(
            out.status.success() && status["resources"].as_array().unwrap().len() == 1,
            "{status}"
        );
        fs::remove_file(path.join("blocked")).unwrap();
        let script = p.dir.path().join("stop.sh");
        let original = fs::read(&script).unwrap();
        fs::write(&script, "touch unauthorized").unwrap();
        assert!(!p.run(GC, env).status.success());
        assert!(!p.dir.path().join("unauthorized").exists());
        fs::write(&script, original).unwrap();
        fs::write(path.join("owner"), "other").unwrap();
        assert!(!p.run(GC, env).status.success());
        assert_eq!(fs::read_to_string(path.join("owner")).unwrap(), "other");
        fs::write(path.join("owner"), owner).unwrap();
        let (gc, out) = p.json(GC, env);
        assert!(out.status.success(), "{gc:#}");
        assert!(!path.join("owner").exists());
        let (after, out) = p.json(RUN, env);
        assert!(out.status.success(), "{after:#}");
        assert_eq!(
            fs::read_to_string(path.join("events"))
                .unwrap()
                .matches("test")
                .count(),
            2
        );
    });
}

fn change(p: &Project, f: impl FnOnce(String) -> String) {
    let path = p.dir.path().join(".fastgate/resources/store.yaml");
    fs::write(&path, f(fs::read_to_string(&path).unwrap())).unwrap();
    common::commit(p.dir.path(), "change recipe");
}

#[test]
fn invalid_stop_leaves_no_state_or_started_instance() {
    fixture(|p, path, env| {
        change(p, |s| {
            s.replace("[sh, stop.sh]", "[missing-stop-test, stop.sh]")
        });
        assert!(!p.run(RUN, env).status.success());
        assert!(!path.join("owner").exists());
        let area = p.home.path().join(".fastgate/resources");
        assert_eq!(fs::read_dir(area).unwrap().count(), 0);
    });
}

#[test]
fn a_first_stop_step_cannot_replace_the_next_script() {
    fixture(|p, path, env| {
        change(p, |s| {
            s.replace(
                "stop:\n",
                "stop:\n  - run: [sh, -c, 'echo touch unauthorized > stop.sh']\n",
            )
        });
        assert!(!p.run(RUN, env).status.success());
        assert!(!p.dir.path().join("unauthorized").exists());
        assert!(path.join("owner").exists());
    });
}

#[test]
fn recovery_checks_new_members_of_declared_globs() {
    fixture(|p, path, env| {
        change(p, |s| s.replace("inputs: [", "inputs: ['*.sql', "));
        fs::write(path.join("blocked"), "").unwrap();
        assert!(!p.run(RUN, env).status.success());
        fs::remove_file(path.join("blocked")).unwrap();
        let file = p.dir.path().join("change.sql");
        fs::write(&file, "new").unwrap();
        assert!(!p.run(GC, env).status.success());
        assert!(path.join("owner").exists());
        fs::remove_file(file).unwrap();
        let (doc, out) = p.json(GC, env);
        assert!(out.status.success(), "{doc}");
    });
}

#[test]
fn failed_second_launch_unwinds_both_resources_in_reverse_order() {
    fixture(|p, path, env| {
        let second = format!(
            r#"inputs: []
start:
  - run: [sh, -c, 'echo second >> "$EVENTS" && exit 1']
    env:
      EVENTS: '{0}/events'
stop:
  - run: [sh, -c, 'echo rollback >> "$EVENTS"']
    env:
      EVENTS: '{0}/events'
"#,
            path.display()
        );
        fs::write(p.dir.path().join(".fastgate/resources/second.yaml"), second).unwrap();
        let api = p.dir.path().join(".fastgate/boundaries/api.toml");
        fs::write(
            &api,
            fs::read_to_string(&api)
                .unwrap()
                .replace("['store']", "['store','second']"),
        )
        .unwrap();
        common::commit(p.dir.path(), "start two private services");
        let (doc, out) = p.json(RUN, env);
        assert!(!out.status.success(), "{doc}");
        assert_eq!(
            fs::read_to_string(path.join("events")).unwrap(),
            "start\nsecond\nrollback\nstop\n",
            "{doc}"
        );
    });
}

#[test]
fn a_forged_private_plan_cannot_authorize_gc() {
    fixture(|p, path, env| {
        fs::write(path.join("blocked"), "").unwrap();
        assert!(!p.run(RUN, env).status.success());
        let id = fs::read_to_string(path.join("owner")).unwrap();
        let plan = p
            .home
            .path()
            .join(".fastgate/resources")
            .join(id.trim())
            .join("stop.json");
        let original = fs::read(&plan).unwrap();
        let mut tampered = original.clone();
        tampered.push(b' ');
        fs::write(&plan, tampered).unwrap();
        fs::remove_file(path.join("blocked")).unwrap();
        let (gc, out) = p.json(GC, env);
        assert!(!out.status.success() && path.join("owner").exists(), "{gc}");
        fs::write(plan, original).unwrap();
        assert!(p.run(GC, env).status.success());
    });
}

#[test]
fn replaced_private_data_is_never_recursively_removed() {
    fixture(|p, path, env| {
        change(p, |s| {
            s.replace("[sh, stop.sh]",r#"[sh, -c, 'mv "$FASTGATE_DIR" "$FASTGATE_DIR.old" && mkdir "$FASTGATE_DIR" && touch "$FASTGATE_DIR/sentinel"']"#)
        });
        let out = p.run(RUN, env);
        let id = fs::read_to_string(path.join("owner")).unwrap();
        let root = p.home.path().join(".fastgate/resources").join(id.trim());
        assert!(root.join("data/sentinel").exists() && !out.status.success());
        assert!(!p.run(GC, env).status.success() && root.join("data/sentinel").exists());
        // A later collection finishes only the deletion. Repeating stop
        // would replace the directory a second time.
        fs::rename(root.join("data"), path.join("replacement")).unwrap();
        fs::rename(root.join("data.old"), root.join("data")).unwrap();
        let (gc, out) = p.json(GC, env);
        assert!(
            out.status.success() && !root.exists() && path.join("replacement/sentinel").exists(),
            "{gc}"
        );
    });
}

#[test]
fn cleanup_recovers_in_reverse_order_after_the_worker_loses_both_stops() {
    fixture(|p, path, env| {
        fs::write(path.join("blocked"), "").unwrap();
        let second = format!(
            r#"inputs: []
start:
  - run: [sh, -c, 'echo second >> "$STORE/events"']
    env:
      STORE: '{0}'
stop:
  - run: [sh, -c, 'test ! -f "$STORE/blocked" && echo rollback >> "$STORE/events"']
    env:
      STORE: '{0}'
"#,
            path.display()
        );
        fs::write(p.dir.path().join(".fastgate/resources/second.yaml"), second).unwrap();
        let api = p.dir.path().join(".fastgate/boundaries/api.toml");
        fs::write(
            &api,
            fs::read_to_string(&api)
                .unwrap()
                .replace("['store']", "['store','second']"),
        )
        .unwrap();
        common::commit(p.dir.path(), "lose stops");
        assert!(!p.run(RUN, env).status.success());
        fs::remove_file(path.join("blocked")).unwrap();
        let (doc, out) = p.json(GC, env);
        assert!(out.status.success(), "{doc}");
        assert_eq!(
            fs::read_to_string(path.join("events")).unwrap(),
            "start\nsecond\ntest\nrollback\nstop\n"
        );
    });
}

mod programs;
mod scripts;

pub(super) mod recovery;
