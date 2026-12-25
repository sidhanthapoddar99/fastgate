//! A server that was killed at its memory limit: the message names the key, and nobody starts the
//! same one again at once.
use super::service::fixture;
use super::*;

const RUN: &[&str] = &["run", "api.own", "--no-cache", "--json"];

#[track_caller]
fn names_the_key(doc: &Value) {
    let told = doc["diagnostics"].to_string();
    for word in [
        "`database.fake` was killed for memory",
        "`container-memory`",
    ] {
        assert!(told.contains(word), "{word}: {told}");
    }
}

/// A line of the script that finds its server killed.
fn killed_in(p: &Project, word: &str) {
    let finds = "    test ! -f \"$EVENTS/oom\" || { echo 'the server was killed for memory' >&2; exit 1; }\n";
    edit(p, "service.sh", word, &format!("{word}{finds}"));
}

#[test]
fn a_start_that_fails_after_a_kill_names_the_key() {
    fixture(|p, state, env| {
        killed_in(p, "start)\n");
        mark(state, "oom");
        names_the_key(&failed(p, RUN, env));
        assert_eq!(said(state, "test"), Vec::<String>::new());
        assert_eq!(said(state, "start"), Vec::<String>::new());
    });
}

/// A new one would meet the same limit. The run after that starts it.
#[test]
fn a_kept_server_that_was_killed_is_ended_and_not_started_again_in_the_same_run() {
    fixture(|p, state, env| {
        killed_in(p, "    say \"ready $DB_NAME\"\n");
        passed(p, RUN, env);
        assert_eq!(kept(p, env), 1);
        mark(state, "oom");
        names_the_key(&failed(p, RUN, env));
        assert_eq!(said(state, "start").len(), 1, "no second server");
        assert_eq!(said(state, "remove").len(), 1);
        unmark(state, "oom");
        passed(p, RUN, env);
        assert_eq!(said(state, "start").len(), 2);
    });
}

#[test]
fn a_service_killed_for_memory_gets_twice_as_much_up_to_a_quarter_of_the_machine() {
    fixture(|p, state, env| {
        memory(p, "128MiB");
        edit(
            p,
            "service.sh",
            "start)\n",
            "start)\n    say \"mem $FASTGATE_MEMORY\"\n",
        );
        killed_in(p, "start)\n    say \"mem $FASTGATE_MEMORY\"\n");
        let machine = [env, &[("FG_TEST_MACHINE", "cpu=8 memory=2GiB")]].concat();

        mark(state, "oom");
        let first = failed(p, RUN, &machine);
        names_the_key(&first);
        let first_told = first["diagnostics"].to_string();
        assert!(
            first_told.contains("The next start gets 256.0 MiB"),
            "{first_told}"
        );

        let second = failed(p, RUN, &machine);
        let second_told = second["diagnostics"].to_string();
        assert!(
            second_told.contains("The next start gets 512.0 MiB"),
            "{second_told}"
        );

        let third = failed(p, RUN, &machine);
        let third_told = third["diagnostics"].to_string();
        assert!(
            third_told.contains("stays at 512.0 MiB"),
            "capped at 1/4 of 2 GiB: {third_told}"
        );

        unmark(state, "oom");
        passed(p, RUN, &machine);
        assert_eq!(
            said(state, "mem"),
            [
                (128u64 << 20).to_string(),
                (256u64 << 20).to_string(),
                (512u64 << 20).to_string(),
                (512u64 << 20).to_string(),
            ]
        );
    });
}
