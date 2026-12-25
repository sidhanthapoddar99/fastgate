//! What a failed command of a service printed reaches the reader and the check's log, without the
//! secrets.
use super::service::fixture;
use super::*;

/// Prints more than is shown, on both streams, then the reason with every secret it knows.
const NOISY: &str = r#"i=0; while [ $i -lt 40 ]; do echo "line-$i."; i=$((i+1)); done
echo "token $API_TOKEN" >&2
if test "${FASTGATE_ENV-/dev/null}" != /dev/null; then
    echo "FOUND_TOKEN=found-in-the-output-file" >> "$FASTGATE_ENV"
    echo "found found-in-the-output-file"
fi
echo "url postgres://app:url-password@db/x"
bare=${1#*app:}
echo "bare ${bare%@db*}"
echo "the cause: port in use" >&2
exit 3
"#;
const NOISE: &str = "[sh, noisy.sh, 'redis://app:argument-password@db']";

/// A service whose commands are quiet, but for `noisy`. A `refresh` that writes nothing made no copy,
/// so it writes a word.
fn with_noise(noisy: &str, check: impl FnOnce(&Project, &Path, Env)) {
    let quiet = "    run: ['true']\n    ready: ['true']\n    \
                 refresh:\n      run: [sh, -c, 'echo MADE=1 >> \"$FASTGATE_ENV\"']\n      \
                 cleanup: ['true']\n    cleanup: ['true']\n";
    let line = |key: &str| match noisy.strip_prefix("refresh.") {
        Some(own) => key.starts_with(&format!("      {own}: ")),
        None => key.starts_with(&format!("    {noisy}: ")),
    };
    let lines = quiet.lines().map(|at| match at.split_once(": ") {
        Some((key, _)) if line(at) => format!("{key}: {NOISE}\n"),
        _ => format!("{at}\n"),
    });
    let service = format!(
        "env: {{ API_TOKEN: hidden-token-1 }}\nservices:\n  noise:\n    reads: [noisy.sh]\n    \
         env: {{ PLAIN: word }}\n    export: [PLAIN]\n{}",
        lines.collect::<String>()
    );
    with_files(&noisy_files(&service), check);
}

/// The check notes that it ran.
fn noisy_files(service: &str) -> [(&str, &str); 3] {
    const CHECK: &str = "\
paths: [client.sh]
custom:
  a:
    type: test
    run: [sh, -c, 'echo test >> ROOT/ran']
    limit: 20s
    reads: []
    resources: [team.noise: { refresh: true }]
";
    [
        (".fastgate/resources/team.yaml", service),
        (".fastgate/boundaries/api.yaml", CHECK),
        ("noisy.sh", NOISY),
    ]
}

const RUN: &[&str] = &["run", "api.a", "--no-cache", "--json"];

/// Has the check take the service as it is, because one with a program in the background belongs to
/// the whole run.
fn as_it_is(p: &Project) {
    let api = ".fastgate/boundaries/api.yaml";
    edit(p, api, "team.noise: { refresh: true }", "team.noise");
}

#[track_caller]
fn reason(text: &str) {
    assert!(text.contains("the cause: port in use"), "{text}");
    let last = text.contains("line-39.") && !text.contains("line-3.");
    assert!(last, "the last lines, and not all of them: {text}");
    for secret in [
        "hidden-token-1",
        "found-in-the-output",
        "url-password",
        "argument-password",
    ] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
}

/// The document, the check's log and a person's screen hold the reason, whichever command it was.
#[test]
fn a_failed_command_of_a_service_shows_what_it_printed() {
    for (noisy, ran) in [
        ("run", false),
        ("refresh.run", false),
        ("refresh.cleanup", true),
    ] {
        with_noise(noisy, |p, state, env| {
            let (doc, out) = p.json(RUN, env);
            assert!(!out.status.success(), "{noisy}: {doc:#}");
            assert_eq!(state.join("ran").exists(), ran, "{noisy}: {doc:#}");
            reason(&doc["diagnostics"].to_string());
            reason(&log_of(&doc));
            let out = p.run(&["run", "api.a", "--no-cache"], env);
            reason(&format!("{}{}", common::stdout(&out), stderr(&out)));
        });
    }
}

/// Each test takes a copy by itself, and its check tells once what went wrong with one.
#[test]
fn a_failed_copy_of_one_test_shows_what_was_printed() {
    const API: &str = ".fastgate/boundaries/api.yaml";
    for noisy in ["refresh.run", "refresh.cleanup"] {
        with_noise(noisy, |p, _, env| {
            common::write(p.dir.path(), "cases/one.txt", "one");
            edit(
                p,
                API,
                "ran']",
                "ran', sh, '{file}']\n    each: [cases/*.txt]",
            );
            edit(p, API, "refresh: true", "refresh: each-test");
            let doc = failed(p, RUN, env);
            reason(&doc["diagnostics"].to_string());
            reason(&log_of(&doc));
        });
    }
}

#[test]
fn a_failed_end_of_a_service_shows_what_it_printed_in_a_collection() {
    with_noise("cleanup", |p, _, env| {
        passed(p, RUN, env);
        let doc = failed(p, GC, env);
        reason(&doc["diagnostics"].to_string());
    });
}

#[test]
fn a_server_that_exits_early_shows_what_it_printed() {
    // Nobody waits for what a program in the background writes for the tests.
    let only_noise = NOISE.replace("[sh, ", "[env, -u, FASTGATE_ENV, sh, ");
    let service = format!(
        "env: {{ API_TOKEN: hidden-token-1 }}\nservices:\n  noise:\n    \
         run:\n      - {{ run: {only_noise}, background: true }}\n    \
         ready: [sleep, '15']\n    env: {{ PLAIN: word }}\n    export: [PLAIN]\n"
    );
    with_files(&noisy_files(&service), |p, state, env| {
        as_it_is(p);
        let doc = failed(p, RUN, env);
        assert!(!state.join("ran").exists(), "{doc:#}");
        let told = doc["diagnostics"].to_string();
        reason(&told);
        assert!(told.contains("exited early"), "{told}");
        reason(&log_of(&doc));
    });
}

/// The time ends a healthy server as well, which is not the reason that nothing got ready.
#[test]
fn a_command_that_waits_past_the_time_is_named_and_not_its_server() {
    let service = "env: { API_TOKEN: hidden-token-1 }\nservices:\n  noise:\n    \
                   run:\n      - { run: [sleep, '600'], background: true }\n    \
                   ready: [sh, waits.sh, 'redis://app:argument-password@db']\n    \
                   env: { PLAIN: word }\n    export: [PLAIN]\n";
    let waits = [("waits.sh", "sh noisy.sh \"$1\" || exec sleep 30\n")];
    let files = [&noisy_files(service)[..], &waits].concat();
    with_files(&files, |p, state, env| {
        as_it_is(p);
        let api = ".fastgate/boundaries/api.yaml";
        edit(p, api, "limit: 20s", "limit: 6s");
        let doc = failed(p, RUN, env);
        assert!(!state.join("ran").exists(), "{doc:#}");
        let told = doc["diagnostics"].to_string();
        reason(&told);
        assert!(told.contains("resource command failed at"), "{told}");
        assert!(!told.contains("exited early"), "{told}");
    });
}

/// The run hides what it saw published. A later collection cannot know the value, so it says that
/// it leaves the output out.
#[test]
fn an_end_never_shows_a_secret_that_the_service_gave() {
    fixture(|p, state, env| {
        let gives = "    echo \"SAID=by-run\" >> \"$FASTGATE_ENV\"\n";
        let more =
            format!("{gives}    echo \"MADE_TOKEN=secret-of-the-service\" >> \"$FASTGATE_ENV\"\n");
        edit(p, "service.sh", gives, &more);
        let refuses = "    test ! -f \"$EVENTS/refuse\" || {\n        \
                       echo \"gave ${MADE_TOKEN-secret-of-the-service}\"; echo 'still up'; exit 1\n    }\n";
        for word in ["drop)\n", "remove)\n"] {
            edit(p, "service.sh", word, &format!("{word}{refuses}"));
        }
        mark(state, "refuse");
        let doc = failed(p, &["run", "api.own", "--no-cache", "--json"], env);
        assert_eq!(said(state, "test").len(), 1, "the check itself ran");
        for text in [doc["diagnostics"].to_string(), log_of(&doc)] {
            assert!(text.contains("still up"), "{text}");
            assert!(!text.contains("secret-of-the-service"), "{text}");
        }
        let doc = failed(p, GC, env);
        let text = doc["diagnostics"].to_string();
        assert!(text.contains("may hold a secret"), "{text}");
        assert!(!text.contains("secret-of-the-service"), "{text}");
        unmark(state, "refuse");
        passed(p, GC, env);
    });
}

/// A run that is killed while a command writes its values leaves the file behind, and nobody
/// recorded whether a secret was among them.
#[test]
fn a_collection_after_a_killed_start_leaves_the_output_out() {
    with_noise("cleanup", |p, _, env| {
        passed(p, RUN, env);
        fs::write(folder(p).join("data/output-run"), "A=b\n").unwrap();
        let text = failed(p, GC, env)["diagnostics"].to_string();
        assert!(text.contains("may hold a secret"), "{text}");
        assert!(!text.contains("the cause: port in use"), "{text}");
    });
}
