//! A file of a service changes while the service starts, while it is asked, and while a check uses
//! it. Nobody can then say what the check had.
use super::service::project;
use super::*;

/// It counts nothing of what the service reads.
const CHECK: &str = "\
paths: [client.sh]
custom:
  t:
    type: test
    run: [sh, client.sh]
    env: { LOG: 'ROOT' }
    reads: [client.sh]
    resources: [database.fake: { refresh: true }]
";
const CLIENT: &str = "echo \"test $DATABASE_URL\" >> \"$LOG/log\"\n";
const RUN: &[&str] = &["run", "api.t", "--json"];

fn checked(check: impl FnOnce(&Project, &Path, Env)) {
    project(CHECK, &[("client.sh", CLIENT)], check);
}

#[test]
fn a_service_that_was_edited_while_it_started_serves_nobody() {
    checked(|p, state, env| {
        let edits = "    echo later >> seed.txt\n    cp seed.txt";
        edit(p, "service.sh", "    cp seed.txt", edits);
        let told = failed(p, RUN, env)["diagnostics"].to_string();
        assert!(
            told.contains("`seed.txt` counts as a file of the service `database.fake`")
                && told.contains("changed while the commands of the service ran"),
            "{told}"
        );
        assert_eq!(said(state, "test"), Vec::<String>::new());
        passed(p, GC, env);
        assert_eq!(said(state, "remove").len(), 1, "and it ended");
    });
}

#[test]
fn a_service_that_was_edited_while_it_was_asked_serves_nobody() {
    checked(|p, state, env| {
        let barrier = Barrier::new();
        let waits = format!(
            "    test ! -f \"$EVENTS/hold\" || {}\n    say \"ready",
            barrier.line
        );
        edit(p, "service.sh", "    say \"ready", &waits);
        passed(p, RUN, env);
        mark(state, "hold");
        let args = ["run", "api.t", "--no-cache", "--json"];
        std::thread::scope(|scope| {
            let next = scope.spawn(|| barrier.beside(|| p.json(&args, env)));
            let asked = barrier.reached();
            common::write(p.dir.path(), "seed.txt", "later\n");
            go_on(asked);
            let (doc, out) = next.join().unwrap();
            assert!(!out.status.success(), "{doc:#}");
            let told = doc["diagnostics"].to_string();
            assert!(
                told.contains("`seed.txt` counts as a file of the service `database.fake`")
                    && told.contains("changed while the commands of the service ran"),
                "{told}"
            );
        });
        assert_eq!(said(state, "test").len(), 1, "only the first run");
        unmark(state, "hold");
        passed(p, GC, env);
    });
}

/// The pass would else answer for the new file, or for the old one once it is back.
#[test]
fn a_service_that_was_edited_under_a_check_leaves_no_pass() {
    for fresh in [true, false] {
        checked(|p, state, env| {
            let barrier = Barrier::new();
            if !fresh {
                let api = ".fastgate/boundaries/api.yaml";
                edit(p, api, "database.fake: { refresh: true }", "database");
            }
            let waits = format!("test ! -f \"$LOG/hold\" || {}\n{CLIENT}", barrier.line);
            edit(p, "client.sh", CLIENT, &waits);
            mark(state, "hold");
            std::thread::scope(|scope| {
                let run = scope.spawn(|| barrier.beside(|| p.run(RUN, env)));
                let held = barrier.reached();
                common::write(p.dir.path(), "seed.txt", "later\n");
                unmark(state, "hold");
                go_on(held);
                run.join().unwrap();
            });
            assert_eq!(said(state, "test").len(), 1, "fresh: {fresh}");
            for (at, seed) in ["later\n", "first data\n"].into_iter().enumerate() {
                common::write(p.dir.path(), "seed.txt", seed);
                let doc = passed(p, RUN, env);
                let ran = said(state, "test").len();
                assert_eq!(ran, at + 2, "fresh: {fresh}, {seed}: {doc:#}");
                common::assert_reused(&passed(p, RUN, env), &["api.t"]);
            }
        });
    }
}

/// How many stored passes can answer. The mark of a red end lies beside them under a name like
/// theirs, and holds the run alone.
fn answers(home: &Path) -> usize {
    let texts = common::passes(home).into_iter().map(fs::read_to_string);
    texts
        .filter(|text| text.as_ref().unwrap().contains("\"verdict\""))
        .count()
}

/// A reader of a pass must never see one whose copy can still fail to end.
#[test]
fn no_pass_can_be_read_while_a_copy_ends() {
    for then in ["pass", "fail", "edit"] {
        checked(|p, state, env| {
            let barrier = Barrier::new();
            let waits = format!(
                "drop)\n    test ! -f \"$EVENTS/hold\" || {}\n",
                barrier.line
            );
            edit(p, "service.sh", "drop)\n", &waits);
            mark(state, "hold");
            let home = p.home.path().join(".fastgate");
            std::thread::scope(|scope| {
                let run = scope.spawn(|| barrier.beside(|| p.json(RUN, env)));
                let ending = barrier.reached();
                assert!(common::passes(&home).is_empty(), "{then}");
                match then {
                    "fail" => mark(state, "full"),
                    "edit" => common::write(p.dir.path(), "client.sh", "exit 1\n"),
                    _ => {}
                }
                unmark(state, "hold");
                go_on(ending);
                let (doc, out) = run.join().unwrap();
                assert_eq!(out.status.success(), then != "fail", "{then}: {doc:#}");
                let want = usize::from(then == "pass");
                assert_eq!(answers(&home), want, "{then}: {doc:#}");
            });
        });
    }
}
