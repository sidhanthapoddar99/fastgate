//! Which checks start a service, which wait for it, and which a service that fails costs.
use super::background::{gone, served, servers};
use super::service::fixture;
use super::*;

const API: &str = ".fastgate/boundaries/api.yaml";

/// The service `gate.slow`, whose `run` is `line`, and the service `gate.broken`.
fn more_services(p: &Project, line: &str) {
    let service = "services:\n  slow:\n    env: { SLOW: word }\n    run: [sh, slow.sh]\n    \
         cleanup: ['true']\n    export: [SLOW]\n  \
         broken:\n    env: { BROKEN: word }\n    run: ['false']\n    \
         cleanup: ['true']\n    export: [BROKEN]\n";
    common::write(p.dir.path(), ".fastgate/resources/gate.yaml", service);
    common::write(p.dir.path(), "slow.sh", line);
    common::commit(p.dir.path(), "two more services");
}

/// Gives the check `name` of the server's boundary these services instead.
fn uses(p: &Project, name: &str, services: &str) {
    let text = fs::read_to_string(p.dir.path().join(API)).unwrap();
    let at = text
        .find(&format!("client.sh, {name}]"))
        .expect("the check");
    let (before, own) = text.split_at(at);
    let own = own.replacen("[web.server]", &format!("[{services}]"), 1);
    common::write(p.dir.path(), API, &format!("{before}{own}"));
    common::commit(p.dir.path(), "other services");
}

/// What the commands made before one of them failed has its end too.
#[test]
fn a_service_that_starts_only_in_part_is_ended_and_the_next_run_starts_a_new_one() {
    fixture(|p, state, env| {
        let run = ["run", "api.own", "--json"];
        mark(state, "broken");
        failed(p, &run, env);
        let left = fs::read_dir(state).unwrap().flatten();
        let left = left.map(|entry| entry.file_name().into_string().unwrap());
        let left = left.filter_map(|name| name.strip_prefix("left-").map(str::to_owned));
        assert_eq!(said(state, "remove"), left.collect::<Vec<_>>());
        assert_eq!(said(state, "remove").len(), 1, "it is not tried twice");
        assert_eq!(said(state, "test"), Vec::<String>::new());
        passed(p, &run, env);
        assert_eq!(said(state, "test").len(), 1);
    });
}

#[test]
fn a_service_that_fails_ends_the_one_that_started_before_it() {
    served(|p, state, env| {
        more_services(p, "true\n");
        uses(p, "a", "web.server, gate.broken");
        failed(p, &["run", "api.a", "--json"], env);
        assert_eq!(said(state, "test"), Vec::<String>::new());
        for server in servers(state) {
            gone(&server);
        }
    });
}

#[test]
fn a_service_that_fails_costs_only_the_checks_that_need_it() {
    served(|p, state, env| {
        more_services(p, "true\n");
        uses(p, "a", "web.server, gate.broken");
        let args = ["run", "api.a", "api.b", "--no-fail-fast", "--json"];
        let doc = failed(p, &args, env);
        let used = said(state, "test");
        assert!(used.len() == 1 && used[0].starts_with("b "), "{used:?}");
        assert_eq!(common::target(&doc, "api.b")["status"], "passed", "{doc:#}");
        for server in servers(state) {
            gone(&server);
        }
    });
}

/// The slow one ends its start only once the other check has run.
#[test]
fn a_check_does_not_wait_for_the_service_of_another() {
    served(|p, state, env| {
        let log = state.join("log");
        let waits = format!(
            "for look in $(seq 600); do grep -qs '^test b ' '{}' && exit; sleep 0.1; done\nexit 1\n",
            log.display()
        );
        more_services(p, &waits);
        uses(p, "a", "web.server, gate.slow");
        passed(p, &["run", "api.a", "api.b", "--json"], env);
        let used = said(state, "test");
        assert!(used[0].starts_with("b ") && used.len() == 2, "{used:?}");
    });
}

/// The service is not there before the run says that the short waiter ended.
#[test]
fn a_check_whose_time_ends_while_it_waits_leaves_the_service_to_the_others() {
    served(|p, state, env| {
        let ended = format!(
            "for look in $(seq 600); do\n    \
             grep -qrs --include=run.log ' end api.a: ' '{}' && exit; sleep 0.05\ndone\n",
            p.home.path().display()
        );
        more_services(p, &ended);
        uses(p, "a", "gate.slow");
        uses(p, "b", "web.server, gate.slow");
        let short = "    run: [sh, client.sh, a]\n";
        edit(p, API, short, &format!("{short}    limit: 1s\n"));
        let args = ["run", "api.a", "api.b", "--no-fail-fast", "--json"];
        let doc = failed(p, &args, env);
        let used = said(state, "test");
        assert!(used.len() == 1 && used[0].starts_with("b "), "{doc:#}");
        assert_eq!(common::target(&doc, "api.b")["status"], "passed", "{doc:#}");
    });
}

const RECIPE: &str = "run: [sh, make.sh]\nreads: [original]\nwrites: [made/word]\n";
const MADE: &str = "\
paths: [make.sh]
custom:
  t:
    type: test
    run: [sh, -c, 'echo \"test $WORD\" >> ROOT/log']
    reads: []
    recipes: [word]
    resources: [words.word]
";
const WORDS: &str = "\
services:
  word:
    env: { WORD: word }
    run: [sh, -c, 'echo \"start $(cat made/word)\" >> ROOT/log']
    cleanup: ['true']
    reads: [made/word]
    export: [WORD]
";

/// A service can read what a recipe makes. When the recipe fails, nobody starts it.
#[test]
fn a_service_starts_after_the_recipe_and_only_if_that_ends_well() {
    let files = [
        (".fastgate/recipes/word.yaml", RECIPE),
        (".fastgate/boundaries/api.yaml", MADE),
        (".fastgate/resources/words.yaml", WORDS),
        ("make.sh", "exit 3\n"),
        ("original", "first\n"),
        (".gitignore", "/made\n"),
    ];
    with_files(&files, |p, state, env| {
        let run = ["run", "api.t", "--json"];
        let told = failed(p, &run, env)["diagnostics"].to_string();
        assert!(told.contains("recipe `word` failed"), "{told}");
        assert_eq!(said(state, "start"), Vec::<String>::new());
        let makes = "mkdir -p made\ncp original made/word\n";
        common::write(p.dir.path(), "make.sh", makes);
        passed(p, &run, env);
        assert_eq!(said(state, "start"), ["first"]);
        // The recipe makes something else, so the service and its check are new too.
        common::write(p.dir.path(), "original", "second\n");
        passed(p, &run, env);
        assert_eq!(said(state, "start"), ["first", "second"]);
        assert_eq!(said(state, "test").len(), 2);
    });
}
