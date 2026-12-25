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

/// A foreign owner keeps the service charged until its real owner is restored.
#[test]
fn a_cleanup_refuses_a_foreign_owner() {
    fixture(|p, state, env| {
        passed(p, RUN, env);
        let owner = state.join("owner");
        let original = fs::read(&owner).unwrap();
        fs::write(&owner, "somebody else").unwrap();
        let told = failed(p, GC, env)["diagnostics"].to_string();
        assert!(told.contains("resource stop failed"), "{told}");
        assert!(owner.exists() && workers::kept(p, env) == 1, "{told}");
        assert_eq!(fs::read_to_string(&owner).unwrap(), "somebody else");
        fs::write(&owner, original).unwrap();
        passed(p, GC, env);
        assert!(!owner.exists());
        assert_eq!(events(state), "start\ntest\nstop\n");
        assert_eq!(workers::kept(p, env), 0);
    });
}

#[test]
fn a_service_whose_cleanup_cannot_be_promised_never_starts() {
    fixture(|p, state, env| {
        let cleanup = "[missing-cleanup-tool, stop-blue.sh]";
        edit(p, FILE, CLEANUP, cleanup);
        let told = refused(p, state, env);
        assert!(told.contains("missing-cleanup-tool"), "{cleanup}: {told}");
        let area = p.home.path().join(".fastgate/resources");
        assert_eq!(fs::read_dir(area).unwrap().count(), 0, "{cleanup}");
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
