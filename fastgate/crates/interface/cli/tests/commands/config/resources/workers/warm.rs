//! A kept preparation and its private copies have independent lifetimes.
use super::*;

pub(super) const SERVICE: &str = r#"inputs: [seed.txt]
max-copies: 2
prepare:
  - run: [sh, .fastgate/resources/scripts/service.sh, build]
    env: {EVENTS: 'ROOT'}
  - run: [sh, .fastgate/resources/scripts/service.sh, migrate]
release:
  - run: [sh, .fastgate/resources/scripts/service.sh, release]
    env: {EVENTS: 'ROOT'}
start:
  - run: [sh, .fastgate/resources/scripts/service.sh, start]
    env: {EVENTS: 'ROOT'}
ready:
  - run: [sh, .fastgate/resources/scripts/service.sh, ready]
    env: {EVENTS: 'ROOT'}
stop:
  - run: [sh, .fastgate/resources/scripts/service.sh, stop]
    env: {EVENTS: 'ROOT'}
"#;

const TOOL: &str = r#"set -eu
g=$FASTGATE_GENERATION
s=$FASTGATE_PREPARED
case "$1" in
build)
    test "$g" = "$FASTGATE_ID" && test "$s" = "$FASTGATE_DIR" || exit 1
    test -z "${FASTGATE_COPY-}"
    echo "build $g" >> "$EVENTS/log"
    echo "$g" > "$s/owner"
    echo "ADMIN_TOKEN=private-build-input" > "$FASTGATE_ENV"
    test ! -f "$EVENTS/broken"
    ;;
migrate)
    test "$ADMIN_TOKEN" = private-build-input
    cp seed.txt "$s/template"
    ;;
ready)
    test -z "${ADMIN_TOKEN-}"
    if test -z "${FASTGATE_COPY-}"; then
        echo "probe $g" >> "$EVENTS/log"
        test "$g" = "$FASTGATE_ID"
        test "$(cat "$s/owner")" = "$g"
        test ! -f "$EVENTS/unhealthy"
        test ! -f "$s/dead"
    else
        test "$COPY_ID" = "$FASTGATE_ID"
    fi
    ;;
start)
    test -z "${ADMIN_TOKEN-}"
    test "$g" != "$FASTGATE_ID"
    test "$(cat "$s/owner")" = "$g"
    echo "start $g" >> "$EVENTS/log"
    cp "$s/template" "$FASTGATE_DIR/data"
    echo "$FASTGATE_ID" > "$FASTGATE_DIR/copy"
    printf 'PRIVATE_FILE=%s/data\nCOPY_ID=%s\n' "$FASTGATE_DIR" "$FASTGATE_ID" > "$FASTGATE_ENV"
    test ! -f "$EVENTS/fail-start"
    ;;
stop)
    test -z "${ADMIN_TOKEN-}"
    test -e "$FASTGATE_DIR/copy" || exit 0
    test "$(cat "$FASTGATE_DIR/copy")" = "$FASTGATE_ID"
    test -f "$s/owner"
    test ! -e "$EVENTS/blocked"
    echo "stop $g" >> "$EVENTS/log"
    if test -e "$EVENTS/poison"; then touch "$s/dead"; fi
    rm "$FASTGATE_DIR/copy"
    ;;
release)
    test -z "${FASTGATE_COPY-}${ADMIN_TOKEN-}"
    test "$g" = "$FASTGATE_ID"
    test -f "$s/owner" || exit 0
    test "$(cat "$s/owner")" = "$g"
    echo "release $g" >> "$EVENTS/log"
    test ! -f "$EVENTS/no-release"
    rm "$s/owner"
    ;;
esac
"#;
const CLIENT: &str = r#"set -eu
test -z "${FASTGATE_GENERATION-}${FASTGATE_PREPARED-}${ADMIN_TOKEN-}"
cat "$PRIVATE_FILE" >> "$LOG"
echo dirty > "$PRIVATE_FILE"
"#;
const RUN: &[&str] = &["run", "a", "--no-cache", "--json"];
pub(super) const GC: &[&str] = &["resources", "gc", "--json"];

pub(super) fn warm(recipe: &str, check: impl FnOnce(&Project, &Path, &Path, &[(&str, &str)])) {
    let storage = tempfile::tempdir().unwrap();
    let root = storage.path();
    with_fixture(
        &recipe.replace("ROOT", root.to_str().unwrap()),
        |p, log, env| {
            common::write(p.dir.path(), ".fastgate/resources/scripts/service.sh", TOOL);
            common::write(p.dir.path(), "seed.txt", "one\n");
            common::write(p.dir.path(), "client.sh", CLIENT);
            common::commit(p.dir.path(), "warm service");
            check(p, root, log, env);
        },
    );
}

#[track_caller]
pub(super) fn run(p: &Project, args: &[&str], env: &[(&str, &str)]) {
    let (doc, out) = p.json(args, env);
    assert!(out.status.success(), "{doc}");
}

pub(super) fn entries(root: &Path, phase: &str) -> Vec<String> {
    fs::read_to_string(root.join("log"))
        .unwrap_or_default()
        .lines()
        .filter_map(|s| {
            let (name, id) = s.split_once(' ')?;
            (name == phase).then(|| id.to_owned())
        })
        .collect()
}

/// The kept service is found again by the program that the manager chose, and the same program
/// releases it later, from a folder where the manager would choose another one.
#[test]
fn a_service_behind_a_version_manager_is_kept_and_released_by_the_same_version() {
    let manager = super::super::manager::Manager::new();
    let recipe = SERVICE.replace("[sh, ", "[keep, ");
    warm(&recipe, |p, root, _, env| {
        let script = p.dir.path().join(".fastgate/resources/scripts/service.sh");
        let marked = TOOL.replace("echo \"release $g\"", "echo \"release $g by $KEPT\"");
        fs::write(&script, marked).unwrap();
        common::commit(p.dir.path(), "the release names its version");
        let env = [env, &[("PATH", manager.search.as_str())]].concat();
        run(p, RUN, &env);
        run(p, RUN, &env);
        let built = entries(root, "build");
        assert_eq!(built.len(), 1, "one service for both runs");
        run(p, GC, &env);
        assert_eq!(entries(root, "release"), [format!("{} by 1", built[0])]);
    });
}

/// A warm service that no test uses is no run: `fastgate queue` lists none, so an update goes on,
/// and the installed version releases the service later. Uninstall counts it apart from runs.
#[test]
fn a_warm_service_without_a_borrower_does_not_stop_an_update() {
    use crate::commands::update::{RELEASES, Releases, copied, later};
    warm(SERVICE, |p, root, _, env| {
        run(p, RUN, env);
        assert!(entries(root, "release").is_empty());
        let (doc, _) = p.json(&["uninstall", "--dry-run", "--json"], env);
        assert_eq!(doc["uninstall"]["active_runs"], 0, "{doc:#}");
        assert_eq!(doc["uninstall"]["kept_services"], 1, "{doc:#}");

        let releases = Releases::with(&later(1));
        let (_bin, program) = copied();
        let from = releases.source();
        let out = common::fastgate_at(
            &program,
            (p.dir.path(), p.home.path()),
            &["update", "--json"],
            &[env, &[(RELEASES, from.as_str())]].concat(),
        );
        let doc: Value = serde_json::from_slice(&out.stdout).expect("a document");
        assert_eq!(doc["update"]["result"], "installed", "{doc:#}");
        run(p, GC, env);
        assert_eq!(entries(root, "release"), entries(root, "build"));
    });
}

/// The homes of an account share one queue, but each keeps the services of its own runs. The others
/// name such a service with its project and its home, whose `gc` ends it.
#[test]
fn a_warm_service_of_another_home_is_named_with_its_home() {
    warm(SERVICE, |p, root, _, env| {
        run(p, RUN, env);
        let home = fs::canonicalize(p.home.path().join(".fastgate")).unwrap();
        let home = home.to_str().unwrap();
        let other = p.home.path().join("other");
        let from_other = [env, &[("FASTGATE_HOME", other.to_str().unwrap())]].concat();
        let left = |known: bool| {
            for command in ["status", "gc"] {
                let (doc, out) = p.json(&["resources", command, "--json"], &from_other);
                assert!(out.status.success(), "{doc:#}");
                assert_eq!(doc["resources"].as_array().unwrap().len(), 0, "{doc:#}");
                let [service] = &doc["elsewhere"].as_array().unwrap()[..] else {
                    panic!("{doc:#}");
                };
                assert_eq!(service["name"], "web", "{doc:#}");
                assert_eq!(service["memory"], 64 << 20, "{doc:#}");
                let worktree = service["worktree"].as_str().unwrap();
                assert!(
                    p.dir
                        .path()
                        .ends_with(Path::new(worktree).file_name().unwrap())
                );
                assert_eq!(service["home"], home, "{doc:#}");
                let text = p.run(&["resources", command], &from_other).stdout;
                let text = String::from_utf8(text).unwrap();
                assert!(
                    text.contains(" external resources of this home\n"),
                    "{text}"
                );
                let way = format!("run `fastgate resources gc` with FASTGATE_HOME={home}");
                assert_eq!(
                    (text.contains(&way), text.contains("is gone")),
                    (known, !known),
                    "{text}"
                );
            }
            let (doc, _) = p.json(&["uninstall", "--dry-run", "--json"], &from_other);
            assert_eq!(
                doc["uninstall"]["kept_services"],
                i32::from(known),
                "{doc:#}"
            );
        };
        left(true);
        assert!(entries(root, "release").is_empty());
        let away = p.home.path().join("away");
        fs::rename(home, &away).unwrap();
        left(false);
        fs::rename(&away, home).unwrap();

        run(p, GC, env);
        assert_eq!(entries(root, "release"), entries(root, "build"));
        let (doc, _) = p.json(GC, &from_other);
        assert_eq!(doc["elsewhere"].as_array().unwrap().len(), 0, "{doc:#}");
    });
}

/// It is built again after an edit of a declared input, of a file that only a step of the start
/// names, and of the program of its stop, and each time the older one is released.
#[test]
fn warm_service_reuses_the_server_and_rebuilds_after_an_edit_of_what_it_names() {
    let recipe = SERVICE
        .replace("start:\n", "start:\n  - run: [cat, start.txt]\n")
        .replace(
            "run: [sh, .fastgate/resources/scripts/service.sh, stop]\n    env: {EVENTS: 'ROOT'}",
            "run: [retire]\n    env: {PATH: 'bin:/usr/bin:/bin', EVENTS: 'ROOT'}",
        );
    warm(&recipe, |p, root, log, env| {
        let dir = p.dir.path();
        let retire = "#!/bin/sh\nexec sh .fastgate/resources/scripts/service.sh stop\n";
        fs::create_dir(dir.join("bin")).unwrap();
        common::write_script(&dir.join("bin/retire"), retire);
        common::write(dir, "start.txt", "first");
        common::commit(dir, "a start and a stop that name files");
        run(p, &["run", "a", "--json"], env);
        let before = fs::read_to_string(root.join("log")).unwrap();
        common::assert_reused(&p.json(&["run", "a", "--json"], env).0, &["a"]);
        assert_eq!(fs::read_to_string(root.join("log")).unwrap(), before);
        run(p, RUN, env);
        assert_eq!(entries(root, "build").len(), 1);
        assert_eq!(entries(root, "probe").len(), 2);
        assert!(entries(root, "release").is_empty());
        for (at, (file, text)) in [
            ("seed.txt", "two\n"),
            ("start.txt", "second"),
            ("bin/retire", &format!("{retire}# changed\n")),
        ]
        .into_iter()
        .enumerate()
        {
            fs::write(dir.join(file), text).unwrap();
            common::commit(dir, file);
            let (doc, out) = p.json(RUN, env);
            assert!(out.status.success(), "{file}: {doc}");
            let built = entries(root, "build");
            assert_eq!(built.len(), at + 2, "{file}");
            assert_ne!(built[at], built[at + 1], "{file}");
            assert_eq!(entries(root, "release"), built[..=at], "{file}");
            assert_eq!(entries(root, "start"), entries(root, "stop"), "{file}");
        }
        let seen = fs::read_to_string(log).unwrap();
        assert_eq!(seen, "one\none\ntwo\ntwo\ntwo\n");
        run(p, GC, env);
        assert_eq!(entries(root, "release"), entries(root, "build"));
        assert!(
            p.json(&["resources", "status", "--json"], env).0["resources"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    });
}

#[test]
fn warm_service_releases_partial_preparation_and_never_retries_start() {
    for (file, starts) in [("broken", 0), ("fail-start", 1)] {
        warm(SERVICE, |p, root, log, env| {
            fs::write(root.join(file), "").unwrap();
            assert!(!p.run(RUN, env).status.success());
            assert_eq!(entries(root, "build").len(), 1);
            assert_eq!(entries(root, "start").len(), starts);
            assert!(!log.exists());
            if starts == 0 {
                assert_eq!(entries(root, "release").len(), 1);
            }
            run(p, GC, env);
            assert_eq!(entries(root, "release"), entries(root, "build"));
        });
    }
}

#[test]
fn warm_service_replaces_an_unhealthy_generation_once() {
    warm(SERVICE, |p, root, log, env| {
        fs::write(root.join("poison"), "").unwrap();
        run(p, RUN, env);
        fs::remove_file(root.join("poison")).unwrap();
        run(p, RUN, env);
        assert_eq!(entries(root, "build").len(), 2);
        assert_eq!(entries(root, "release").len(), 1);
        fs::write(root.join("unhealthy"), "").unwrap();
        assert!(!p.run(RUN, env).status.success());
        assert_eq!(entries(root, "build").len(), 3);
        assert_eq!(entries(root, "release").len(), 3);
        assert_eq!(fs::read_to_string(log).unwrap(), "one\none\n");
    });
}

#[test]
fn warm_run_sharing_uses_one_copy_until_both_targets_finish() {
    warm(&format!("share: run\n{SERVICE}"), |p, root, log, env| {
        common::write(
            p.dir.path(),
            "client.sh",
            "cat \"$PRIVATE_FILE\" >> \"$LOG\"",
        );
        common::commit(p.dir.path(), "read only");
        run(p, &["run", "a", "b", "--json"], env);
        assert_eq!(entries(root, "build").len(), 1);
        assert_eq!(entries(root, "start").len(), 1);
        assert_eq!(entries(root, "stop").len(), 1);
        assert_eq!(fs::read_to_string(log).unwrap(), "one\none\n");
        run(p, GC, env);
    });
}

mod faults;
mod idle;
mod memory;
mod overlap;
mod pressure;
mod recovery;

pub(super) fn queue(env: &[(&str, &str)]) -> fastgate_queue::Store {
    let runtime = env
        .iter()
        .find(|v| v.0 == "FASTGATE_PRIVATE_QUEUE")
        .unwrap()
        .1;
    fastgate_queue::Store::at(&Path::new(runtime).join("fastgate/queue")).unwrap()
}

#[test]
fn a_warm_case_hides_the_preparation_secret_on_new_and_reopened_generations() {
    warm(SERVICE, |p, _, _, env| {
        let dir = p.dir.path();
        common::write(
            dir,
            ".fastgate/boundaries/api.toml",
            &format!(
                "paths=['cases/**']\nresources=['web']\n[target.a]\nparallel=false\n{}",
                native::FILES
            ),
        );
        common::write(dir, "cases/one.txt", "one");
        let helper = TOOL
            .replace(
                "cp seed.txt",
                r#"echo "$ADMIN_TOKEN" > "$s/password"
    cp seed.txt"#,
            )
            .replace(
                "start)",
                r#"start)
    echo "copy preparation refused" >&2
    cat "$s/password" >&2
    exit 1"#,
            );
        common::write(dir, ".fastgate/resources/scripts/service.sh", &helper);
        common::commit(dir, "generation publishes a private setting");
        for fresh in [true, false] {
            let (doc, out) = p.json(RUN, env);
            assert!(!out.status.success());
            let log = fs::read_to_string(doc["targets"][0]["log"].as_str().unwrap()).unwrap();
            for text in [doc["diagnostics"].to_string(), log] {
                assert!(
                    !text.contains("private-build-input"),
                    "preparation value reached output"
                );
                assert!(
                    text.contains(if fresh {
                        "copy preparation refused"
                    } else {
                        "may hold a secret"
                    }),
                    "{text}"
                );
            }
        }
        run(p, GC, env);
    })
}

#[test]
fn a_new_preparation_failure_keeps_its_reason_after_a_private_generation() {
    warm(SERVICE, |p, root, _, env| {
        let script=TOOL.replace("test ! -f \"$EVENTS/broken\"",r#"if test -f "$EVENTS/broken"; then echo "replacement failed" >&2; echo private-build-input >&2; exit 1; fi"#);
        common::write(
            p.dir.path(),
            ".fastgate/resources/scripts/service.sh",
            &script,
        );
        common::commit(p.dir.path(), "generation replacement failure");
        run(p, RUN, env);
        fs::write(root.join("unhealthy"), "").unwrap();
        fs::write(root.join("broken"), "").unwrap();
        let (doc, out) = p.json(RUN, env);
        assert!(!out.status.success());
        let text = doc["diagnostics"].to_string();
        assert!(
            !text.contains("private-build-input") && text.contains("replacement failed"),
            "{text}"
        );
        run(p, GC, env);
    })
}
