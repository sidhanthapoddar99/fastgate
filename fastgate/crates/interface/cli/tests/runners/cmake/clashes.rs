//! Tests that cannot run beside each other, in a project that plain `ctest` passes.

use super::project::{ALONE, C, Project, passes};
use crate::common::assert_reused;
use serde_json::Value;
use std::fs;

/// `one` and `two` want one file, and `reader` reads what both left.
const LISTS: &str = "
cmake_minimum_required(VERSION 3.15)
project(fixture C)
enable_testing()
add_executable(share share.c)
foreach(test one two calm reader)
  add_test(NAME ${test} COMMAND share ${test})
endforeach()
set_tests_properties(reader PROPERTIES DEPENDS \"one;two\")
";

/// Notes the start and the end of each test, and fails in the ways that its name asks for.
const SHARE: &str = r#"
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>
static void note(const char *name, const char *what) {
    FILE *journal = fopen("journal", "a");
    fprintf(journal, "%s %s\n", name, what);
    fclose(journal);
}
static int test(const char *name) {
    if (!strncmp(name, "fail", 4)) return 1;
    if (!strcmp(name, "slow")) sleep(20);
    if (!strcmp(name, "nap")) usleep(1500000);
    /* Fails the first time it runs, as a clash would. Its note lies outside the build folder,
       because a second attempt starts without the files the first call made there. */
    if (!strcmp(name, "once")) return access("../ran", F_OK) ? !close(creat("../ran", 0600)) : 0;
    /* `keeper` loses what it keeps to `sweeper` beside it, and `sweeper` never fails. */
    if (!strcmp(name, "keeper")) {
        close(creat("kept", 0600));
        usleep(1500000);
        int lost = access("kept", F_OK);
        unlink("kept");
        return lost != 0;
    }
    if (!strcmp(name, "sweeper")) {
        for (int waited = 0; waited < 40 && unlink("kept"); waited++) usleep(50000);
        return 0;
    }
    /* `store` keeps a key and leaves `half` when `wipe` beside it takes the key. It will not
       start over what it left, as a test that refuses to overwrite a stored key. */
    if (!strcmp(name, "store")) {
        if (!access("half", F_OK)) return 1;
        close(creat("key", 0600));
        usleep(1500000);
        if (access("key", F_OK)) return !close(creat("half", 0600));
        unlink("key");
        return 0;
    }
    if (!strcmp(name, "wipe")) {
        for (int waited = 0; waited < 40 && unlink("key"); waited++) usleep(50000);
        return 0;
    }
    if (!strcmp(name, "reader")) return access("one", R_OK) || access("two", R_OK);
    if (strcmp(name, "one") && strcmp(name, "two") && strcmp(name, "three")) return 0;
    int shared = open("shared", O_CREAT | O_EXCL, 0600);
    if (shared < 0) {
        creat("beaten", 0600);
        return 1;
    }
    /* Long enough for the other one to start, also on a busy machine. */
    for (int waited = 0; waited < 20 && access("beaten", F_OK); waited++) usleep(100000);
    close(shared);
    unlink("beaten");
    unlink("shared");
    return close(creat(name, 0600));
}
int main(int count, char **words) {
    note(words[1], "starts");
    int failed = test(words[1]);
    note(words[1], "ends");
    return failed;
}
"#;

fn project(lists: &str) -> Option<Project> {
    Project::new(&[("CMakeLists.txt", lists), ("share.c", SHARE)])
}

/// A project with the tests `tests` beside one that passes. `properties` is said for each.
fn lists(tests: &str, properties: &str) -> String {
    let more = format!(
        "foreach(test {tests})\n  add_test(NAME ${{test}} COMMAND share ${{test}})\n  \
         {properties}\nendforeach()\n"
    );
    format!(
        "{}{more}",
        LISTS.replace("one two calm reader", "calm").replace(
            "set_tests_properties(reader PROPERTIES DEPENDS \"one;two\")\n",
            "",
        )
    )
}

/// An edit of the program that all of these tests are, so that no kept pass answers for one.
fn edit(project: &Project, time: usize) {
    let edited = format!("{SHARE}const char edit[] = \"{time}\";\n");
    project.write("share.c", &edited);
}

fn log(doc: &Value) -> String {
    let path = doc["targets"][0]["log"].as_str().expect("a log");
    fs::read_to_string(path).expect("the log")
}

/// What the tests of the last run noted, in order.
fn journal(project: &Project) -> Vec<String> {
    let path = project.folders()[0].join("build/journal");
    let text = fs::read_to_string(&path).expect("a journal");
    fs::remove_file(path).expect("an old journal");
    text.lines().map(str::to_owned).collect()
}

#[test]
fn tests_that_share_a_file_pass_with_a_warning_and_then_run_apart() {
    let Some(project) = project(LISTS) else {
        return;
    };
    let run = || project.run(&["--cache", "c.unit"]);
    let first = run();
    passes(&first);
    let said = first.0["diagnostics"].to_string();
    assert!(said.contains("FG6016"), "{said}");
    assert!(said.contains("failed beside other tests"), "{said}");
    assert!(said.contains("`RESOURCE_LOCK` or `RUN_SERIAL`"), "{said}");
    assert!(log(&first.0).contains("once more, alone"));
    let lost = match said.contains("`share one`") {
        true => "one",
        false => "two",
    };
    journal(&project);

    // The next one that runs them all looks at no test twice.
    edit(&project, 2);
    let second = run();
    passes(&second);
    assert!(!second.0["diagnostics"].to_string().contains("FG6016"));
    let noted = journal(&project);
    assert_eq!(noted.len(), 8, "{noted:?}");
    let apart = [
        format!("{lost} starts"),
        format!("{lost} ends"),
        "reader starts".into(),
        "reader ends".into(),
    ];
    assert_eq!(noted[4..], apart, "{noted:?}");
    assert_reused(&run().0, &["c.unit"]);
}

#[test]
fn a_project_that_keeps_its_tests_apart_gets_one_call_again() {
    // Two of the three fail, and each would meet the other again in a wide second call.
    let lists = lists("one two three", "");
    let Some(project) = project(&lists) else {
        return;
    };
    let calls = || {
        let run = project.run(&["c.unit"]);
        passes(&run);
        let calls = log(&run.0).matches("Total Test time").count();
        (calls, run.0["diagnostics"].to_string().contains("FG6016"))
    };
    assert_eq!(calls(), (2, true));
    // The two known ones run apart beside the third, which they may meet: that costs a second
    // attempt, and which of them loses is the machine's choice.
    edit(&project, 2);
    let (again, _) = calls();
    assert!([2, 3].contains(&again), "{again}");
    let lock = "set_tests_properties(one two three PROPERTIES RESOURCE_LOCK shared)\n";
    project.write("CMakeLists.txt", &format!("{lists}{lock}"));
    assert_eq!(calls(), (1, false));
}

/// Tests known to clash run in a call of their own, one at a time, while the others run.
#[test]
fn tests_apart_run_while_the_others_run() {
    let Some(project) = project(&lists("once nap", "")) else {
        return;
    };
    let run = || project.run(&["c.unit"]);
    let first = run();
    passes(&first);
    assert!(first.0["diagnostics"].to_string().contains("FG6016"));
    journal(&project);
    edit(&project, 2);
    let second = run();
    passes(&second);
    assert!(!second.0.to_string().contains("FG6016"), "{:#}", second.0);
    let log = log(&second.0);
    assert_eq!(log.matches("Total Test time").count(), 2, "{log}");
    assert!(!log.contains("once more"), "{log}");
    let noted = journal(&project);
    let at = |line: &str| noted.iter().position(|noted| noted == line);
    let apart = at("once starts").expect("`once` ran");
    assert!(apart < at("nap ends").expect("`nap` ran"), "{noted:?}");
}

/// Of two tests that clash, only the one that loses is known, so beside the others it may meet the
/// other again. Then it runs after the others, and its pass is kept again.
#[test]
fn a_test_that_loses_beside_the_others_twice_runs_after_them() {
    let Some(project) = project(&lists("keeper sweeper", "")) else {
        return;
    };
    let run = || project.run(&["--cache", "c.unit"]);
    let again = |run: &(Value, i32)| log(&run.0).contains("once more");
    for (time, retried) in [(1, true), (2, true), (3, false)] {
        edit(&project, time);
        let ran = run();
        passes(&ran);
        assert_eq!(again(&ran), retried, "run {time}: {}", log(&ran.0));
    }
    assert_reused(&run().0, &["c.unit"]);
}

/// A test that lost beside another may leave a file it will not start over. Its second attempt
/// starts without the files the first call made, as it would alone.
#[test]
fn a_second_attempt_starts_without_what_the_first_call_left() {
    let Some(project) = project(&lists("store wipe", "")) else {
        return;
    };
    let ran = project.run(&["c.unit"]);
    passes(&ran);
    assert!(
        ran.0["diagnostics"].to_string().contains("FG6016"),
        "{:#}",
        ran.0
    );
    let log = log(&ran.0);
    assert!(
        log.contains("removed what the first call made") && log.contains("half"),
        "{log}"
    );
}

#[test]
fn a_test_that_fails_alone_too_is_red_and_gets_one_second_attempt() {
    let Some(project) = project(&lists("failing", "")) else {
        return;
    };
    let red = |args: &[&str], again: bool| {
        let (doc, exit) = project.run(args);
        assert_eq!((exit, &doc["cases"]["failed"]), (1, &1.into()), "{doc:#}");
        let log = log(&doc);
        assert_eq!(log.contains("once more"), again, "{log}");
        assert!(!doc.to_string().contains("FG6016"), "{doc:#}");
    };
    // Alone it has nothing to clash with.
    red(&["c.unit", "--case", "share failing"], false);
    red(&["c.unit"], true);
    red(&["c.unit"], false);
    project.write(
        "share.c",
        &SHARE.replace(
            "return 1;\n    if (!strcmp(name, \"slow",
            "return 0;\n    if (!strcmp(name, \"slow",
        ),
    );
    passes(&project.run(&["c.unit"]));
    project.write("share.c", SHARE);
    red(&["c.unit"], true);
}

#[test]
fn some_failures_get_no_second_attempt() {
    let many: Vec<String> = (0..21).map(|at| format!("fail{at}")).collect();
    for (tests, properties, failed) in [
        // A second one could take as long again.
        (
            "slow",
            "set_tests_properties(slow PROPERTIES TIMEOUT 0.3)",
            1,
        ),
        // Nothing ran beside it.
        (
            "fail",
            "set_tests_properties(fail PROPERTIES RUN_SERIAL ON)",
            1,
        ),
        // So many would take too long one after another.
        (many.join(" ").as_str(), "", 21),
    ] {
        let Some(project) = project(&lists(tests, properties)) else {
            return;
        };
        let (doc, exit) = project.run(&["c.unit"]);
        if tests == "slow" {
            let unjudged = crate::common::assert_timeout(&doc, exit, "share slow");
            assert_eq!(
                doc["cases"]["failed"],
                failed - i32::from(unjudged),
                "{doc:#}"
            );
        } else {
            assert_eq!(
                (exit, &doc["cases"]["failed"]),
                (1, &failed.into()),
                "{doc:#}"
            );
        }
        let log = log(&doc);
        assert!(!log.contains("once more, alone"), "{log}");
        assert_eq!(log.contains("too many"), failed > 20, "{log}");
    }
}

/// So a failure there is the test's own.
#[test]
fn one_thread_is_the_projects_own_order() {
    let Some(project) = project(LISTS) else {
        return;
    };
    project.config(&format!("{C}parallel: false\n"), ALONE);
    let run = project.run(&["c.unit"]);
    passes(&run);
    assert!(!run.0.to_string().contains("FG6016"), "{:#}", run.0);
    project.write("CMakeLists.txt", &lists("failing", ""));
    let (doc, exit) = project.run(&["c.unit"]);
    assert_eq!(exit, 1, "{doc:#}");
    assert!(!log(&doc).contains("once more"), "{}", log(&doc));
}
