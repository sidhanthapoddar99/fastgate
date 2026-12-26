//! One running service for every group, run and worktree that wants the same, and a fresh copy of it
//! for each test. The service here is a folder that a script makes.
use super::*;
use std::collections::BTreeSet;

const SCRIPT: &str = r#"set -eu
say() { echo "$*" >> "$EVENTS/log"; }
case "$1" in
start)
    test -d "$DB_FOLDER"
    test -f "$EVENTS/broken" && { rm "$EVENTS/broken"; touch "$EVENTS/left-$DB_NAME"; exit 1; }
    mkdir "$EVENTS/$DB_NAME"
    cp seed.txt "$EVENTS/$DB_NAME/template"
    echo "SAID=by-run" >> "$FASTGATE_ENV"
    say "start $DB_NAME $DB_PORT"
    ;;
ready)
    test "$SAID" = by-run
    say "ready $DB_NAME"
    test -d "$EVENTS/$DB_NAME"
    ;;
copy)
    n=0
    say "copy $FASTGATE_COPIES"
    while test "$n" -lt "$FASTGATE_COPIES"; do
        n=$((n + 1))
        id=$(od -An -v -tx1 -N8 /dev/urandom | tr -d ' \n')
        echo "DATABASE_URL=fake://tests@127.0.0.1:$DB_PORT/$id" >> "$FASTGATE_ENV.$n"
        cp "$EVENTS/$DB_NAME/template" "$EVENTS/$DB_NAME/$id"
        say "made $id"
    done
    test ! -f "$EVENTS/fail-copy" || { echo "no room for a copy"; exit 1; }
    kill -0 "$FASTGATE_OWNER_PID"
    ;;
drop)
    test ! -f "$EVENTS/full" || { echo "no space left for a connection"; exit 1; }
    test ! -f "$EVENTS/slow-drop" || sleep 0.8
    test "$ADMIN_URL" = "fake://root@127.0.0.1:$DB_PORT/app"
    rm -f "$EVENTS/$DB_NAME/${DATABASE_URL##*/}"
    say "drop ${DATABASE_URL##*/}"
    test ! -f "$EVENTS/killed" || echo "the server was killed for memory"
    ;;
remove)
    rm -rf "${EVENTS:?}/$DB_NAME"
    say "remove $DB_NAME"
    ;;
esac
"#;

/// Each test finds the first data in its copy, whoever else runs, and spoils it.
const CLIENT: &str = r#"set -eux
test -z "${DB_PORT-}${SAID-}${EVENTS-}"
file=$(ls "$LOG"/fastgate-*/"${DATABASE_URL##*/}")
test "$(cat "$file")" = "$(cat seed.txt)"
test "$FULL" = "$DATABASE_URL?schema=a"
test "${ADMIN_URL%%@*}" = fake://root
echo spoiled > "$file"
if test "$#" = 1; then
    folder=${file%/*}
    busy="$LOG/busy${MARKS-}/${folder##*/}"
    mkdir -p "$busy"
    touch "$busy/${DATABASE_URL##*/}"
    test "$(ls "$busy" | wc -l)" -le 3
    while test -f "$LOG/hold"; do sleep 0.05; done
    sleep 0.05
    rm "$busy/${DATABASE_URL##*/}"
fi
echo "test ${DATABASE_URL##*/}" >> "$LOG/log"
"#;

const SERVICE: &str = r#"env: { EVENTS: 'ROOT' }
services:
  fake:
    request: { DB_PORT: port, DB_NAME: name, DB_FOLDER: folder }
    env:
      DATABASE_URL: 'fake://root@127.0.0.1:{DB_PORT}/app'
      ADMIN_URL: '{DATABASE_URL}'
    run: [sh, service.sh, start]
    ready: [sh, service.sh, ready]
    refresh:
      run: [sh, service.sh, copy]
      several: true
      cleanup: [sh, service.sh, drop]
    cleanup: [sh, service.sh, remove]
    reads: [seed.txt]
    export: [DATABASE_URL, ADMIN_URL]
    at-once: 3
"#;

const CHECK: &str = r#"
    type: test
    reads: [client.sh, seed.txt]
    env: { LOG: 'ROOT', FULL: '{DATABASE_URL}?schema=a' }
"#;

/// Two checks with a copy for each file, one that takes the service as it is, and one that wants it
/// fresh.
fn boundary() -> String {
    let each = "run: [sh, client.sh, '{file}']
    each: [cases/*.txt]
    resources: [database.fake: { refresh: each-test }]";
    let once =
        |uses: &str| format!("parallel: false\n    run: [sh, client.sh]\n    resources: [{uses}]");
    let checks = [
        ("a", each.to_owned()),
        ("b", each.to_owned()),
        ("whole", once("database")),
        ("own", once("database.fake: { refresh: true }")),
    ];
    let checks = checks.map(|(name, own)| format!("  {name}:{CHECK}    {own}\n"));
    format!("paths: ['**']\ncustom:\n{}", checks.concat())
}

pub(super) fn fixture(check: impl FnOnce(&Project, &Path, Env)) {
    let cases: Vec<_> = (0..5).map(|case| format!("cases/{case}.txt")).collect();
    let cases: Vec<_> = cases.iter().map(|name| (name.as_str(), "one")).collect();
    project(&boundary(), &cases, check);
}

/// A project with the service, this boundary and these files.
pub(super) fn project(
    boundary: &str,
    files: &[(&str, &str)],
    check: impl FnOnce(&Project, &Path, Env),
) {
    let own = [
        (".fastgate/resources/database.yaml", SERVICE),
        (".fastgate/boundaries/api.yaml", boundary),
        ("service.sh", SCRIPT),
        ("client.sh", CLIENT),
        ("seed.txt", "first data\n"),
    ];
    with_files(&[&own[..], files].concat(), check);
}

/// The copies that are there now.
pub(super) fn copies(state: &Path) -> Vec<String> {
    let folders = fs::read_dir(state)
        .unwrap()
        .map(|entry| entry.unwrap().path());
    let services = folders.filter(|path| {
        let name = path.file_name().unwrap().to_string_lossy();
        name.starts_with("fastgate-")
    });
    let files = services.flat_map(|path| fs::read_dir(path).unwrap());
    let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
    names.filter(|name| name != "template").collect()
}

const ALL: &[&str] = &["run", "api.a", "api.b", "api.whole", "api.own", "--json"];

#[test]
fn every_group_shares_one_service_and_every_test_has_a_copy_of_its_own() {
    fixture(|p, state, env| {
        let (doc, out) = p.json(ALL, env);
        assert!(out.status.success(), "{doc:#} {}", stderr(&out));
        assert_eq!(said(state, "start").len(), 1, "one service for four groups");
        assert_eq!(said(state, "ready").len(), 1, "a run asks it once");
        let used = said(state, "test");
        let own: BTreeSet<_> = used.iter().collect();
        assert_eq!(
            (used.len(), own.len()),
            (12, 12),
            "no copy served two tests"
        );
        let made = said(state, "made");
        assert!(own.iter().all(|copy| made.contains(copy)));
        assert!(
            said(state, "copy").len() < made.len(),
            "one call makes several"
        );
        assert_eq!(copies(state), Vec::<String>::new(), "each copy has ended");

        // Nothing changed, so no command of the service runs.
        let before = fs::read_to_string(state.join("log")).unwrap();
        let (doc, _) = p.json(ALL, env);
        common::assert_reused(&doc, &["api.a", "api.b", "api.whole", "api.own"]);
        assert_eq!(fs::read_to_string(state.join("log")).unwrap(), before);

        // How much memory it may have says nothing of the tests.
        memory(p, "96MiB");
        let (doc, _) = p.json(ALL, env);
        common::assert_reused(&doc, &["api.a", "api.b", "api.whole", "api.own"]);
        memory(p, LIGHT_SERVICE);

        // A file that it reads makes another service.
        fs::write(p.dir.path().join("seed.txt"), "second data\n").unwrap();
        let (doc, out) = p.json(ALL, env);
        assert!(out.status.success(), "{doc:#} {}", stderr(&out));
        let started = said(state, "start");
        assert_eq!(started.len(), 2);
        assert_ne!(started[0], started[1], "another name and another port");
        p.run(&["resources", "gc"], env);
        assert_eq!(said(state, "remove").len(), 2);
        assert_eq!(copies(state), Vec::<String>::new());
    });
}

/// What a command wrote before it failed can stand for something that is there.
#[test]
fn a_refresh_that_wrote_and_then_failed_still_gets_its_cleanup() {
    fixture(|p, state, env| {
        fs::write(state.join("fail-copy"), "").unwrap();
        for group in ["api.a", "api.whole"] {
            let (doc, out) = p.json(&["run", group, "--json"], env);
            assert!(!out.status.success(), "{doc:#}");
            let text = doc.to_string();
            for told in ["service.sh copy", "database.fake", "no room for a copy"] {
                assert!(text.contains(told), "{told}: {doc:#}");
            }
        }
        assert_eq!(said(state, "test"), Vec::<String>::new());
        assert!(said(state, "made").len() >= 2);
        assert_eq!(copies(state), Vec::<String>::new());
    });
}

/// Only the command that ends a copy can see that the service lost a process and went on. Its test
/// passed, and still nobody knows on what.
#[test]
fn a_cleanup_that_reports_a_kill_for_memory_leaves_no_pass() {
    fixture(|p, state, env| {
        for (group, cases) in [("api.a", 5), ("api.own", 1)] {
            let before = said(state, "test").len();
            fs::write(state.join("killed"), "").unwrap();
            let (doc, out) = p.json(&["run", group, "--json"], env);
            assert!(!out.status.success(), "{doc:#}");
            let text = doc["diagnostics"].to_string();
            for told in [
                "`database.fake` was killed for memory",
                "`container-memory`",
            ] {
                assert_eq!(
                    text.matches(told).count(),
                    2,
                    "once, as text and as shown: {doc:#}"
                );
            }
            assert_eq!(copies(state), Vec::<String>::new(), "each copy ended");
            fs::remove_file(state.join("killed")).unwrap();
            let (doc, out) = p.json(&["run", group, "--json"], env);
            assert!(out.status.success(), "{doc:#}");
            assert_eq!(
                said(state, "test").len(),
                before + 2 * cases,
                "no pass was kept"
            );
        }
    });
}

/// A copy whose end nobody saw is no pass, and the message says what was not seen.
#[test]
fn a_copy_that_cannot_be_shown_gone_is_told_with_its_reason() {
    fixture(|p, _, env| {
        let unseen = [("FG_TEST_UNPROVED_RETIREMENT", "drop")];
        let (doc, out) = p.json(&["run", "api.a", "--json"], &[env, &unseen].concat());
        assert_eq!(out.status.code(), Some(3), "{doc:#}");
        let why = "`sh service.sh drop`: resource command retirement could not be confirmed: \
                   process retirement could not be confirmed";
        assert!(doc.to_string().contains(why), "{doc:#}");
    });
}

/// The delay belongs to the service, so the log names it once for all the tests that waited.
#[test]
fn a_group_reports_its_wait_for_a_fresh_copy() {
    fixture(|p, _, env| {
        edit(p, "service.sh", "copy)\n", "copy)\n    sleep 1.3\n");
        let doc = passed(p, &["run", "api.a", "--json"], env);
        let log = log_of(&doc);
        let waits: Vec<_> = log
            .lines()
            .filter(|line| line.contains("the tests waited "))
            .collect();
        assert_eq!(waits.len(), 1, "{log}");
        assert!(
            waits[0].contains("in all for a fresh `database.fake`"),
            "{log}"
        );
    });
}

mod crash;
mod groups;
mod late;
mod lives;
mod lost;
mod named;
mod own_env;
mod own_file;
mod place;
mod rust_cases;
mod unsound;
mod words;
mod wrapped;
