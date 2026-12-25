//! What ends a service: the commands that stood there when it started, on the files as they were
//! then. Until they worked, nothing gives its memory back.
use super::workers::{Env, GC, edit, failed, folder, passed, with_files};
use super::*;
use std::fs;
use std::path::Path;

mod programs;
mod recovery;
mod scripts;

const RUN: &[&str] = &["run", "api.leaf", "--json"];
const FILE: &str = ".fastgate/resources/store.yaml";

const SERVICE: &str = "\
services:
  store:
    request: { OWNER: name }
    args: { kind: blue }
    env: { STORE: 'ROOT' }
    run: [sh, start.sh]
    cleanup: [sh, 'stop-{kind}.sh']
    export: [OWNER]
";
/// The line of [`SERVICE`] that the tests replace.
const CLEANUP: &str = "[sh, 'stop-{kind}.sh']";
const START: &str = r#"set -eu
echo "$OWNER" > "$STORE/owner"
echo start >> "$STORE/events"
"#;
/// It ends only what it can show to be its own.
const STOP: &str = r#"set -eu
echo attempt >> "$STORE/attempts"
sh stop-part.sh
test "$(cat "$STORE/owner")" = "$OWNER"
rm "$STORE/owner"
echo stop >> "$STORE/events"
"#;
const CHECK: &str = "\
paths: [client.sh]
custom:
  leaf:
    type: test
    run: [sh, client.sh]
    env: { LOG: 'ROOT' }
    reads: [client.sh]
    resources: [store]
";
const CLIENT: &str = r#"set -eu
test "$OWNER" = "$(cat "$LOG/owner")"
echo test >> "$LOG/events"
"#;
/// What stands where a script stood. It must never run.
const OTHER: &str = "touch \"$STORE/unauthorized\"\n";

fn fixture(check: impl FnOnce(&Project, &Path, Env)) {
    let files = [
        (FILE, SERVICE),
        (".fastgate/boundaries/api.yaml", CHECK),
        ("start.sh", START),
        ("stop-blue.sh", STOP),
        ("stop-part.sh", "true\n"),
        ("client.sh", CLIENT),
    ];
    with_files(&files, check);
}

fn events(state: &Path) -> String {
    fs::read_to_string(state.join("events")).unwrap_or_default()
}

/// The run was refused before a command of the service began, and it left nothing.
#[track_caller]
fn refused(p: &Project, state: &Path, env: Env) -> String {
    let before = events(state);
    let doc = failed(p, RUN, env);
    assert_eq!(events(state), before, "{doc:#}");
    assert_eq!(workers::kept(p, env), 0, "{doc:#}");
    doc["diagnostics"].to_string()
}

/// Each of the changes stands alone, and the service stays charged after each.
#[test]
fn a_cleanup_refuses_a_forged_plan_another_script_behind_its_own_and_a_foreign_owner() {
    fixture(|p, state, env| {
        passed(p, RUN, env);
        // The checkout has no say in it any more.
        fs::write(p.dir.path().join("stop-part.sh"), OTHER).unwrap();
        let (owner, own) = (state.join("owner"), folder(p));
        // One byte more, and still the same plan to a reader.
        let forged = fs::read_to_string(own.join("stop.json")).unwrap() + " ";
        for (file, other, why) in [
            (own.join("stop.json"), forged.as_str(), "stop plan changed"),
            (own.join("release/stop-part.sh"), OTHER, "inputs or program"),
            (owner.clone(), "somebody else", "resource stop failed"),
        ] {
            let original = fs::read(&file).unwrap();
            fs::write(&file, other).unwrap();
            let told = failed(p, GC, env)["diagnostics"].to_string();
            assert!(told.contains(why), "{}: {told}", file.display());
            assert!(owner.exists() && workers::kept(p, env) == 1, "{told}");
            assert_eq!(fs::read_to_string(&file).unwrap(), other);
            fs::write(&file, original).unwrap();
        }
        passed(p, GC, env);
        assert!(!owner.exists() && !state.join("unauthorized").exists());
        assert_eq!(events(state), "start\ntest\nstop\n");
        assert_eq!(workers::kept(p, env), 0);
    });
}

#[test]
fn a_service_whose_cleanup_cannot_be_promised_never_starts() {
    fixture(|p, state, env| {
        fs::write(state.join("outside.sh"), OTHER).unwrap();
        let outside = format!("[sh, '{}/outside.sh']", state.display());
        let mut line = CLEANUP;
        for (cleanup, why) in [
            (
                "[missing-cleanup-tool, stop-blue.sh]",
                "missing-cleanup-tool",
            ),
            (outside.as_str(), "inside the project"),
        ] {
            edit(p, FILE, line, cleanup);
            line = cleanup;
            let told = refused(p, state, env);
            assert!(told.contains(why), "{cleanup}: {told}");
            let area = p.home.path().join(".fastgate/resources");
            assert_eq!(fs::read_dir(area).unwrap().count(), 0, "{cleanup}");
        }
    });
}

#[test]
fn a_first_line_cannot_replace_the_script_of_the_next() {
    fixture(|p, state, env| {
        let replaces = "[[sh, -c, 'echo touch unauthorized > stop-blue.sh'], [sh, stop-blue.sh]]";
        edit(p, FILE, CLEANUP, replaces);
        passed(p, RUN, env);
        let told = failed(p, GC, env)["diagnostics"].to_string();
        assert!(told.contains("inputs or program changed"), "{told}");
        assert!(state.join("owner").exists());
        assert!(!p.dir.path().join("unauthorized").exists());
    });
}

/// Nobody but fastgate made the folder that it deletes. The commands ended the service already, so
/// what is left of the end does not run them again.
#[test]
fn a_folder_that_took_the_place_of_the_services_own_is_never_deleted() {
    fixture(|p, state, env| {
        let swaps = r#"[sh, -c, 'sh stop-blue.sh && mv "$FASTGATE_DIR" "$FASTGATE_DIR.old" && mkdir "$FASTGATE_DIR" && touch "$FASTGATE_DIR/sentinel"']"#;
        edit(p, FILE, CLEANUP, swaps);
        passed(p, RUN, env);
        let own = folder(p);
        for _ in 0..2 {
            failed(p, GC, env);
            assert!(own.join("data/sentinel").exists());
        }
        fs::rename(own.join("data"), state.join("other")).unwrap();
        fs::rename(own.join("data.old"), own.join("data")).unwrap();
        passed(p, GC, env);
        assert!(!own.exists() && state.join("other/sentinel").exists());
        let attempts = fs::read_to_string(state.join("attempts")).unwrap();
        assert_eq!(attempts, "attempt\n");
    });
}
