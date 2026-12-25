//! What happens to the older version of a service: one that chooses its place itself makes room.
use super::*;
use std::time::{Duration, Instant};

/// Like a port or a container's name, the folder can be taken only once.
const PLACE_SCRIPT: &str = r#"set -eu
case "$1" in
start)
    test ! -f "$EVENTS/slow" || sleep 6
    mkdir "$PLACE" && cp word.txt "$PLACE/word" && echo "start $(cat word.txt)" >> "$EVENTS/log"
    ;;
look)
    cmp word.txt "$PLACE/word"
    test ! -f "$EVENTS/wait" || touch "$EVENTS/in"
    while [ -f "$EVENTS/wait" ]; do sleep 0.05; done
    ;;
end) echo "end $(cat "$PLACE/word")" >> "$EVENTS/log" && rm -r "$PLACE" ;;
esac
"#;

pub(super) const PLACES: &str = r#"env: { EVENTS: 'ROOT' }
services:
  fixed:
    env: { PLACE: '{EVENTS}/fixed' }
    run: [sh, place.sh, start]
    ready: [sh, -c, 'test -f "$PLACE/word"']
    cleanup: [sh, place.sh, end]
    reads: [word.txt]
    export: [PLACE]
  own:
    request: { OWN: name }
    env: { PLACE: '{EVENTS}/{OWN}' }
    run: [sh, place.sh, start]
    ready: [sh, -c, 'test -f "$PLACE/word"']
    cleanup: [sh, place.sh, end]
    reads: [word.txt]
    export: [PLACE]
"#;

const LOOKS: &str = "\
paths: ['**']
custom:
  fixed:
    type: test
    parallel: false
    run: [sh, place.sh, look]
    env: { EVENTS: 'ROOT' }
    reads: []
    resources: [places.fixed]
  own:
    type: test
    parallel: false
    run: [sh, place.sh, look]
    env: { EVENTS: 'ROOT' }
    reads: []
    resources: [places.own]
";

pub(super) fn places(check: impl FnOnce(&Project, &Path, &[(&str, &str)])) {
    let files = [("place.sh", PLACE_SCRIPT), ("word.txt", "one\n")];
    project(LOOKS, &files, |p, state, env| {
        let services = PLACES.replace("ROOT", state.to_str().unwrap());
        common::write(p.dir.path(), ".fastgate/resources/places.yaml", &services);
        common::commit(p.dir.path(), "services at a place");
        check(p, state, env);
    });
}

pub(super) fn log(state: &Path) -> String {
    let log = fs::read_to_string(state.join("log")).unwrap_or_default();
    log.lines().collect::<Vec<_>>().join(", ")
}

/// How many services fastgate still keeps.
pub(super) fn kept(p: &Project, env: &[(&str, &str)]) -> usize {
    let (left, _) = p.json(&["resources", "status", "--json"], env);
    left["resources"].as_array().unwrap().len()
}

#[test]
fn a_service_with_a_place_of_its_own_choice_ends_before_its_next_version_starts() {
    places(|p, state, env| {
        let run = |word: &str| {
            common::write(p.dir.path(), "word.txt", word);
            let (doc, out) = p.json(&["run", "api.fixed", "--no-cache", "--json"], env);
            assert!(out.status.success(), "{doc:#} {}", stderr(&out));
        };
        // The first version comes back too, and must not meet the data of the second.
        for word in ["one\n", "two\n", "two\n", "one\n"] {
            run(word);
        }
        let mut want = "start one, end one, start two, end two, start one".to_owned();
        assert_eq!(log(state), want);
        // The script that ends it is also one of its files.
        let script = PLACE_SCRIPT.replace("echo \"end ", "echo \"END ");
        common::write(p.dir.path(), "place.sh", &script);
        run("one\n");
        want.push_str(", end one, start one");
        assert_eq!(log(state), want);
        assert_eq!(kept(p, env), 1, "nothing is left that could end its data");
    });
}

/// Its groups ask for it with other `args`, and nothing says that these choose the place.
#[test]
fn a_variant_at_the_same_place_makes_room_too() {
    places(|p, state, env| {
        let looks = LOOKS.replace("ROOT", state.to_str().unwrap());
        let looks = looks.replacen(
            "[places.fixed]",
            "[places.fixed: { args: { word: two } }]",
            1,
        );
        let looks = looks.replacen("[places.own]", "[places.fixed]", 1);
        common::write(p.dir.path(), ".fastgate/boundaries/api.yaml", &looks);
        let services = PLACES.replace("ROOT", state.to_str().unwrap());
        let services = services.replacen("    env:", "    args: { word: one }\n    env:", 1);
        let services = services.replacen(
            "'{EVENTS}/fixed' }",
            "'{EVENTS}/fixed', WORD: '{word}' }",
            1,
        );
        common::write(p.dir.path(), ".fastgate/resources/places.yaml", &services);
        let script = PLACE_SCRIPT.replace("cp word.txt", "echo \"$WORD\" >");
        let script = script.replace("start $(cat word.txt)", "start $WORD");
        let script = script.replace(
            "cmp word.txt \"$PLACE/word\"",
            "cat \"$PLACE/word\" >> \"$EVENTS/log\"",
        );
        common::write(p.dir.path(), "place.sh", &script);
        for name in ["api.fixed", "api.own", "api.fixed"] {
            let (doc, out) = p.json(&["run", name, "--no-cache", "--json"], env);
            assert!(out.status.success(), "{doc:#} {}", stderr(&out));
        }
        let want = "start two, two, end two, start one, one, end one, start two, two";
        assert_eq!(log(state), want);
    });
}

#[test]
fn a_service_with_a_name_from_fastgate_stays_beside_its_next_version() {
    places(|p, state, env| {
        for word in ["one\n", "two\n", "one\n"] {
            common::write(p.dir.path(), "word.txt", word);
            let (doc, out) = p.json(&["run", "api.own", "--no-cache", "--json"], env);
            assert!(out.status.success(), "{doc:#} {}", stderr(&out));
        }
        assert_eq!(
            log(state),
            "start one, start two",
            "the first is used again"
        );
        assert_eq!(kept(p, env), 2);
    });
}

/// Two runs with two versions of a service at one place: the later one waits for the first, and the
/// wait is no part of its own time.
#[test]
fn a_run_waits_for_the_one_that_uses_the_older_version() {
    places(|p, state, env| {
        let tmp = tempfile::tempdir().unwrap();
        let other = tmp.path().join("peer");
        p.git(&["worktree", "add", "-q", "--detach", other.to_str().unwrap()]);
        common::write(p.dir.path(), "word.txt", "two\n");
        let limited = |limit: &str| {
            let looks = LOOKS.replace("ROOT", state.to_str().unwrap());
            let limit = format!("    limit: {limit}\n    reads: []");
            let looks = looks.replacen("    reads: []", &limit, 1);
            common::write(p.dir.path(), ".fastgate/boundaries/api.yaml", &looks);
        };
        let args = ["run", "api.fixed", "--no-cache", "--json"];
        // Room for both runs at once.
        let machine = (fastgate_queue::TEST_MACHINE_ENV, "cpu=4 memory=16GiB");
        let env = &[env, &[machine]].concat();
        fs::write(state.join("wait"), "").unwrap();
        std::thread::scope(|scope| {
            let peer = scope.spawn(|| common::fastgate(&other, p.home.path(), &args, env));
            let end = Instant::now() + Duration::from_secs(120);
            while !state.join("in").exists() && !peer.is_finished() && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(50));
            }
            limited("2s");
            let (doc, out) = p.json(&args, env);
            assert_eq!(out.status.code(), Some(3), "{doc:#}");
            let text = doc.to_string();
            assert!(text.contains("a run still uses another version"), "{text}");
            assert_eq!(log(state), "start one");

            // The wait and the slow start together take longer than the limit.
            limited("10s");
            fs::write(state.join("slow"), "").unwrap();
            let next = scope.spawn(|| p.json(&args, env));
            std::thread::sleep(Duration::from_secs(7));
            fs::remove_file(state.join("wait")).unwrap();
            let (peer, (doc, out)) = (peer.join().unwrap(), next.join().unwrap());
            let peer_said = String::from_utf8_lossy(&peer.stdout);
            assert!(peer.status.success(), "{peer_said}");
            assert!(out.status.success(), "{doc:#}");
            assert_eq!(log(state), "start one, end one, start two");
            let run = fs::read_to_string(doc["log"]["path"].as_str().unwrap()).unwrap();
            let said =
                "a run uses `places.fixed` in another version; `request` lets both run at once";
            assert!(run.contains(said), "{run}");
        });
    });
}
