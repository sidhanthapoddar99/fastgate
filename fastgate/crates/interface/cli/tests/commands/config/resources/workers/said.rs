//! What a failed resource command printed reaches the reader and the target's log, without secrets.
use super::*;

/// Prints more than is shown, on both streams, then the reason with every secret it knows.
const NOISE: &str = r#"i=0; while [ $i -lt 40 ]; do echo "line-$i."; i=$((i+1)); done
echo "token $API_TOKEN" >&2
if [ -n "${FASTGATE_ENV-}" ]; then
    echo "FOUND_TOKEN=found-in-the-output-file" > "$FASTGATE_ENV"
    echo "found found-in-the-output-file"
fi
echo "url postgres://app:url-password@db/x"
bare=${1#*app:}
echo "bare ${bare%@db*}"
echo "the cause: port in use" >&2
exit 3
"#;

const NOISY: &str = "  - run: [sh, .fastgate/resources/scripts/noisy.sh, 'redis://app:argument-password@db']\n    env: {API_TOKEN: hidden-token-1}\n";

const QUIET: &str = "  - run: ['true']\n";

fn with_noise(recipe: &str, check: impl FnOnce(&Project, &Path, &[(&str, &str)])) {
    with_fixture(recipe, |p, log, env| {
        let path = ".fastgate/resources/scripts/noisy.sh";
        common::write(p.dir.path(), path, NOISE);
        common::commit(p.dir.path(), "noisy command");
        check(p, log, env);
    });
}

fn reason(text: &str) {
    assert!(text.contains("the cause: port in use"), "{text}");
    assert!(
        text.contains("line-39.") && !text.contains("line-3."),
        "{text}"
    );
    for secret in [
        "hidden-token-1",
        "found-in-the-output",
        "url-password",
        "argument-password",
    ] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
}

/// Runs `a` as a tool: the document and the target's log each hold the reason, and the test ran only
/// when `ran`.
fn told(recipe: &str, ran: bool) {
    told_then(recipe, ran, |_, _| ());
}

fn told_then(recipe: &str, ran: bool, then: impl FnOnce(&Project, &[(&str, &str)])) {
    with_noise(recipe, |p, log, env| {
        let (doc, out) = p.json(&["run", "a", "--no-cache", "--json"], env);
        assert!(!out.status.success(), "{doc:#}");
        assert_eq!(log.exists(), ran, "{doc:#}");
        reason(&doc["diagnostics"].to_string());
        let kept = doc["targets"][0]["log"].as_str().expect("a log");
        reason(&fs::read_to_string(kept).expect("the log exists"));
        then(p, env);
    });
}

/// A run of `recipe`, which publishes nothing, ends as `passes` says, and a later collection fails
/// on the noisy command and says why.
fn told_by_collection(recipe: &str, passes: bool) {
    with_noise(recipe, |p, _, env| {
        common::write(p.dir.path(), "client.sh", "true\n");
        common::commit(p.dir.path(), "a client that needs no values");
        let out = p.run(&["run", "a", "--no-cache"], env);
        assert_eq!(out.status.success(), passes, "{}", stderr(&out));
        let (doc, out) = p.json(&["resources", "gc", "--json"], env);
        assert!(!out.status.success(), "{doc:#}");
        reason(&doc["diagnostics"].to_string());
    });
}

fn with(step: &str) -> String {
    PRIVATE.replace(&format!("{step}:\n"), &format!("{step}:\n{NOISY}"))
}

/// A person's screen shows what the document holds, whichever step it was.
#[test]
fn a_failed_start_ready_or_prepare_shows_what_it_printed() {
    told_then(&with("start"), false, |p, env| {
        let out = p.run(&["run", "a", "--no-cache"], env);
        let shown = String::from_utf8_lossy(&out.stdout);
        reason(&format!("{shown}{}", stderr(&out)));
    });
    told(&with("ready"), false);
    let prepare = format!("prepare:\n{NOISY}start:\n");
    told(&PRIVATE.replace("start:\n", &prepare), false);
}

#[test]
fn a_shared_service_that_fails_shows_what_it_printed() {
    told(&format!("share: run\n{}", with("start")), false);
}

#[test]
fn a_failed_stop_shows_what_it_printed_after_the_test_and_in_a_collection() {
    let recipe = PRIVATE.replace("stop: []\n", &format!("stop:\n{NOISY}"));
    told(&recipe, true);
    let open = format!("inputs: []\nstart:\n{QUIET}stop:\n{NOISY}");
    told_by_collection(&open, false);
}

#[test]
fn a_server_that_exits_early_shows_what_it_printed() {
    let start = NOISY.replace("    env", "    background: true\n    env");
    let ready = "ready:\n  - run: [python3, -c, 'import signal; signal.pause()']\n";
    told(
        &format!("inputs: []\nstart:\n{start}{ready}stop: []\n"),
        false,
    );
}

#[test]
fn a_server_that_never_stops_printing_still_serves_its_test() {
    let recipe = r#"inputs: []
start:
  - run: [mkfifo, "{dir}/startup"]
  - run: [sh, -c, 'touch "$FASTGATE_DIR/data"; echo up > "$FASTGATE_DIR/startup"; exec yes']
    background: true
ready:
  - run: [sh, -c, 'read up < "$FASTGATE_DIR/startup"; printf "PRIVATE_FILE=%s/data\nPRIVATE_TOKEN=token\n" "$FASTGATE_DIR" > "$FASTGATE_ENV"']
stop: []
"#;
    with_fixture(recipe, |p, log, env| {
        let (doc, out) = p.json(&["run", "a", "--no-cache", "--json"], env);
        assert!(out.status.success() && log.exists(), "{doc:#}");
    });
}

#[test]
fn a_failed_identity_shows_what_it_printed_when_a_command_needs_it() {
    let probe =
        "  run: [sh, .fastgate/resources/scripts/noisy.sh]\n  env: {API_TOKEN: hidden-token-1}\n";
    told(
        &PRIVATE.replace("  run: [printf, 'version-1']\n", probe),
        false,
    );
}

#[test]
fn a_failed_warm_preparation_or_release_shows_what_it_printed() {
    let warm = |prepare: &str, release: &str| {
        format!(
            "inputs: []\nprepare:\n{prepare}release:\n{release}start:\n{QUIET}ready:\n{QUIET}stop: []\n"
        )
    };
    told(&warm(NOISY, QUIET), false);
    told_by_collection(&warm(QUIET, NOISY), true);
}

/// The run hides what it saw published. A later collection cannot know the value, so it says that
/// it leaves the output out.
#[test]
fn a_stop_never_shows_a_secret_the_resource_published() {
    let stop = "stop:\n  - run: [sh, -c, 'echo \"gave secret-resource-test\"; echo \"still up\"; exit 1']\n";
    with_fixture(&PRIVATE.replace("stop: []\n", stop), |p, log, env| {
        let (doc, out) = p.json(&["run", "a", "--no-cache", "--json"], env);
        assert!(!out.status.success() && log.exists(), "{doc:#}");
        let kept = fs::read_to_string(doc["targets"][0]["log"].as_str().unwrap()).unwrap();
        for text in [doc["diagnostics"].to_string(), kept] {
            assert!(text.contains("still up"), "{text}");
            assert!(!text.contains("secret-resource-test"), "{text}");
        }
        let (doc, out) = p.json(&["resources", "gc", "--json"], env);
        assert!(!out.status.success(), "{doc:#}");
        let text = doc["diagnostics"].to_string();
        assert!(text.contains("may hold a secret"), "{text}");
        assert!(!text.contains("secret-resource-test"), "{text}");
    });
}

/// The deadline ends a healthy server as well, which is not the reason that nothing got ready.
#[test]
fn a_command_that_waits_past_the_deadline_is_named_and_not_its_server() {
    let recipe = r#"inputs: []
start:
  - run: [python3, -c, 'import signal; signal.pause()']
    background: true
ready:
  - run: [sh, -c, 'echo "waiting for port 1"; exec sleep 30']
stop: []
"#;
    with_fixture(recipe, |p, log, env| {
        let path = p.dir.path().join(".fastgate/boundaries/api.toml");
        let text = fs::read_to_string(&path).unwrap();
        fs::write(
            &path,
            text.replace("[target.a]", "[target.a]\ntimeout='8s'"),
        )
        .unwrap();
        common::commit(p.dir.path(), "short deadline");
        let (doc, out) = p.json(&["run", "a", "--no-cache", "--json"], env);
        assert!(!out.status.success() && !log.exists(), "{doc:#}");
        let text = doc["diagnostics"].to_string();
        assert!(
            text.contains("resource command failed at") && text.contains("waiting for port 1"),
            "{text}"
        );
        assert!(!text.contains("exited early"), "{text}");
    });
}

/// A run that is killed while a command writes its values leaves the file behind, and nobody
/// recorded whether a secret was among them.
#[test]
fn a_collection_after_a_killed_start_leaves_the_output_out() {
    let recipe = format!("inputs: []\nstart:\n{QUIET}stop:\n{NOISY}");
    with_noise(&recipe, |p, _, env| {
        assert!(!p.run(&["run", "a", "--no-cache"], env).status.success());
        let plan = record(p.home.path()).expect("the stop is still owed");
        fs::write(plan.with_file_name("data").join("output-0"), "A=b\n").unwrap();
        let (doc, out) = p.json(&["resources", "gc", "--json"], env);
        assert!(!out.status.success(), "{doc:#}");
        let text = doc["diagnostics"].to_string();
        assert!(text.contains("may hold a secret"), "{text}");
        assert!(!text.contains("the cause: port in use"), "{text}");
    });
}

fn record(folder: &Path) -> Option<std::path::PathBuf> {
    fs::read_dir(folder).ok()?.flatten().find_map(|entry| {
        let path = entry.path();
        match entry.file_type().ok()?.is_dir() {
            true => record(&path),
            false => (entry.file_name() == "stop.json").then_some(path),
        }
    })
}

#[test]
fn a_failed_private_case_keeps_the_cause_and_hides_its_published_value() {
    let publish = "  - run: [sh, -c, 'echo CASE_TOKEN=secret-resource-test > \"$FASTGATE_ENV\"']\n";
    let fail = "  - run: [sh, -c, 'echo \"gave secret-resource-test\"; echo \"copy $FASTGATE_CASE unavailable\" >&2; exit 1']\n";
    for step in ["ready", "stop"] {
        let mut recipe = PRIVATE.replace("start:\n", &format!("start:\n{publish}"));
        recipe = if step == "ready" {
            recipe.replace("ready:\n", &format!("ready:\n{fail}"))
        } else {
            recipe.replace("stop: []\n", &format!("stop:\n{fail}"))
        };
        with_fixture(&recipe, |p, _, env| {
            common::write(
                p.dir.path(),
                ".fastgate/boundaries/api.toml",
                &format!(
                    "paths=['cases/**']\nresources=['web']\n[target.a]\nparallel=false\n{}",
                    native::FILES
                ),
            );
            common::write(p.dir.path(), "cases/one.txt", "one");
            common::write(p.dir.path(), "client.sh", "test -f \"$PRIVATE_FILE\"\n");
            common::commit(p.dir.path(), "one failing resource per file");
            let (doc, out) = p.json(&["run", "a", "--no-cache", "--json"], env);
            assert!(!out.status.success());
            let log = fs::read_to_string(doc["targets"][0]["log"].as_str().unwrap()).unwrap();
            let mut texts = vec![doc["diagnostics"].to_string(), log];
            if step == "ready" {
                let screen = p.run(&["run", "a", "--no-cache"], env);
                let shown = String::from_utf8_lossy(&screen.stdout);
                texts.push(format!("{shown}{}", stderr(&screen)));
            }
            for text in texts {
                assert!(
                    text.contains("copy cases/one.txt unavailable"),
                    "{step}: {text}"
                );
                assert!(!text.contains("secret-resource-test"), "{step}: {text}");
            }
        });
    }
}

#[test]
fn an_early_private_server_exit_is_logged_once_for_the_case() {
    let start = NOISY.replace("    env", "    background: true\n    env");
    let ready = "ready:\n  - run: [python3, -c, 'import signal; signal.pause()']\n";
    with_noise(
        &format!("inputs: []\nstart:\n{start}{ready}stop: []\n"),
        |p, _, env| {
            common::write(
                p.dir.path(),
                ".fastgate/boundaries/api.toml",
                &format!(
                    "paths=['cases/**']\nresources=['web']\n[target.a]\nparallel=false\n{}",
                    native::FILES
                ),
            );
            common::write(p.dir.path(), "cases/one.txt", "one");
            common::commit(p.dir.path(), "server exits during private setup");
            let (doc, out) = p.json(&["run", "a", "--json"], env);
            assert!(!out.status.success());
            let log = fs::read_to_string(doc["targets"][0]["log"].as_str().unwrap()).unwrap();
            assert_eq!(log.matches("the cause: port in use").count(), 1, "{log}");
        },
    );
}
