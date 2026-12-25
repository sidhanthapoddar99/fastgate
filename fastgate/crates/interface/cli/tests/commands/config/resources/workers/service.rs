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
    test "$ADMIN_URL" = "fake://root@127.0.0.1:$DB_PORT/app"
    rm -f "$EVENTS/$DB_NAME/${DATABASE_URL##*/}"
    say "drop ${DATABASE_URL##*/}"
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
    mkdir -p "$LOG/busy"
    touch "$LOG/busy/$$"
    test "$(ls "$LOG/busy" | wc -l)" -le 3
    sleep 0.05
    rm "$LOG/busy/$$"
fi
echo "test ${DATABASE_URL##*/}" >> "$LOG/log"
"#;

const SERVICE: &str = r#"inputs: [seed.txt]
share: SHARE
prepare: [{run: [sh, service.sh, start]}]
ready: [{run: [sh, service.sh, ready]}]
start: [{run: [sh, service.sh, copy]}]
stop: [{run: [sh, service.sh, drop]}]
release: [{run: [sh, service.sh, remove]}]
service:
  name: database.fake
  refresh: REFRESH
  request: {DB_PORT: port, DB_NAME: name, DB_FOLDER: folder}
  env:
    DATABASE_URL: 'fake://root@127.0.0.1:{DB_PORT}/app'
    ADMIN_URL: '{DATABASE_URL}'
    EVENTS: 'ROOT'
  export: [DATABASE_URL, ADMIN_URL]
  several: true
  at_once: 3
"#;

const GROUPS: &str = r#"paths=['**']
[target.a]
resources=['each']
KIND
[target.b]
resources=['each']
KIND
[target.whole]
resources=['once']
runner='command'
command=['sh','client.sh']
env={LOG='ROOT'}
resource-env={FULL='{DATABASE_URL}?schema=a'}
[target.own]
resources=['own']
runner='command'
command=['sh','client.sh']
env={LOG='ROOT'}
resource-env={FULL='{DATABASE_URL}?schema=a'}
"#;
const KIND: &str = r#"runner='command'
per-file={files=['cases/*.txt'],command=['sh','client.sh','{file}']}
env={LOG='ROOT'}
resource-env={FULL='{DATABASE_URL}?schema=a'}"#;

fn fixture(check: impl FnOnce(&Project, &Path, &[(&str, &str)])) {
    let state = tempfile::tempdir().unwrap();
    let events = state.path().to_str().unwrap();
    let of = |share: &str, refresh: &str| {
        let text = SERVICE.replace("SHARE", share).replace("REFRESH", refresh);
        text.replace("ROOT", events)
    };
    with_fixture(&of("per-worker", "each-test"), |p, _, env| {
        let root = p.dir.path();
        fs::remove_dir_all(root.join(".fastgate/resources/team")).unwrap();
        for (name, share, refresh) in [
            ("each", "per-worker", "each-test"),
            ("own", "per-worker", "group"),
            ("once", "run", "run"),
        ] {
            let file = format!(".fastgate/resources/{name}.yaml");
            common::write(root, &file, &of(share, refresh));
        }
        let groups = GROUPS.replace("KIND", KIND).replace("ROOT", events);
        common::write(root, ".fastgate/boundaries/api.toml", &groups);
        common::write(root, "service.sh", SCRIPT);
        common::write(root, "client.sh", CLIENT);
        common::write(root, "seed.txt", "first data\n");
        for case in 0..5 {
            common::write(root, &format!("cases/{case}.txt"), "one");
        }
        common::commit(root, "a service of the project");
        let env = [env, &[common::FIXED_QUEUE, (common::LIGHT_JOBS.0, "4096")]].concat();
        check(p, state.path(), &env);
    });
}

/// The words after each `word` of the service's log.
fn said(state: &Path, word: &str) -> Vec<String> {
    let log = fs::read_to_string(state.join("log")).unwrap_or_default();
    let lines = log.lines().filter_map(|line| line.split_once(' '));
    let own = lines.filter(|(first, _)| *first == word);
    own.map(|(_, rest)| rest.to_owned()).collect()
}

/// The copies that are there now.
fn copies(state: &Path) -> Vec<String> {
    let folders = fs::read_dir(state).unwrap().map(|entry| entry.unwrap().path());
    let services = folders.filter(|path| {
        let name = path.file_name().unwrap().to_string_lossy();
        name.starts_with("fastgate-")
    });
    let files = services.flat_map(|path| fs::read_dir(path).unwrap());
    let names = files.map(|file| file.unwrap().file_name().into_string().unwrap());
    names.filter(|name| name != "template").collect()
}

const ALL: &[&str] = &["run", "a", "b", "whole", "own", "--json"];

#[test]
fn every_group_shares_one_service_and_every_test_has_a_copy_of_its_own() {
    fixture(|p, state, env| {
        let (doc, out) = p.json(ALL, env);
        assert!(out.status.success(), "{doc:#} {}", stderr(&out));
        assert_eq!(said(state, "start").len(), 1, "one service for four groups");
        assert_eq!(said(state, "ready").len(), 1, "a run asks it once");
        let used = said(state, "test");
        let own: BTreeSet<_> = used.iter().collect();
        assert_eq!((used.len(), own.len()), (12, 12), "no copy served two tests");
        let made = said(state, "made");
        assert!(own.iter().all(|copy| made.contains(copy)));
        assert!(said(state, "copy").len() < made.len(), "one call makes several");
        assert_eq!(copies(state), Vec::<String>::new(), "each copy has ended");

        // Nothing changed, so no command of the service runs.
        let before = fs::read_to_string(state.join("log")).unwrap();
        let (doc, _) = p.json(ALL, env);
        common::assert_reused(&doc, &["a", "b", "whole", "own"]);
        assert_eq!(fs::read_to_string(state.join("log")).unwrap(), before);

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
        for group in ["a", "whole"] {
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
