//! A red ends the pass that its program kept, whichever way the run was asked for.

use super::{CONFIG, EVERY, Programs};
use std::fs;

/// `b` fails while a file is there that nothing declares, so its key is the same in a green and in a
/// red run, as with a flaky test. The run after the red one, which `args` asked for, must start it
/// again. `draws` says whether the red one checks the target's own pass.
fn after_a_red_run(args: &[&str], draws: bool) {
    let Some(programs) = Programs::new(Some(EVERY)) else {
        return;
    };
    let tools = programs.project.tools.path();
    let (bad, draw) = (tools.join("bad"), tools.join("draw"));
    let source = super::test("b").replace(
        "  return part_b()",
        "  if (fopen(getenv(\"BAD\"), \"r\")) return 1;\n  return part_b()",
    );
    programs.edit("test_b.c", &source);
    programs.config(CONFIG, &format!(", BAD = '{}'", bad.display()));
    crate::common::commit(programs.project.sample.dir.path(), "b reads a file");
    let run = |args: &[&str]| {
        let _ = fs::remove_file(&programs.ran);
        let env = [("FG_TEST_DRAW_SAMPLES", draw.to_str().expect("a path"))];
        let (doc, exit) = programs.project.run_env(&[&["c"], args].concat(), &env);
        (programs.said(), exit, doc)
    };
    let (ran, exit, doc) = run(&[]);
    assert_eq!((ran, exit), (vec!["a".into(), "b".into()], 0), "{doc:#}");

    fs::write(&bad, "").expect("write");
    match draws {
        true => fs::write(&draw, "").expect("write"),
        // The target's own pass answers no more, so the programs' passes must.
        false => programs.edit("part_a.c", super::CHANGED_A),
    }
    let (ran, exit, doc) = run(args);
    assert_eq!(exit, 1, "{doc:#}");
    assert!(ran.contains(&"b".into()), "{doc:#}");
    let _ = fs::remove_file(&draw);

    let (ran, exit, doc) = run(&[]);
    assert!(ran.contains(&"b".into()), "b did not run: {doc:#}");
    assert_eq!(exit, 1, "{doc:#}");
}

#[test]
fn a_red_in_a_run_without_reuse_ends_the_programs_pass() {
    after_a_red_run(&["--no-cache"], false);
}

#[test]
fn a_red_in_a_run_of_some_cases_ends_the_programs_pass() {
    after_a_red_run(&["--filter", "b"], false);
}

#[test]
fn a_red_in_a_check_of_the_targets_own_pass_ends_the_programs_pass() {
    after_a_red_run(&[], true);
}

/// CTest came to no end of its own, so it left no report and no word on `b`, which was running.
#[test]
fn a_program_without_a_result_in_a_run_that_was_cut_off_loses_its_pass() {
    let Some(programs) = Programs::new(Some(EVERY)) else {
        return;
    };
    let bad = programs.project.tools.path().join("bad");
    let source = super::test("b").replace(
        "  return part_b()",
        "  if (fopen(getenv(\"BAD\"), \"r\")) kill(getppid(), SIGKILL);\n  return part_b()",
    );
    let source = format!("#include <signal.h>\n#include <unistd.h>\n{source}");
    programs.edit("test_b.c", &source);
    programs.config(CONFIG, &format!(", BAD = '{}'", bad.display()));
    assert_eq!(programs.ran(&[]), ["a", "b"]);

    fs::write(&bad, "").expect("write");
    programs.edit("part_a.c", super::CHANGED_A);
    for args in [&["--no-cache"][..], &[]] {
        let (doc, exit) = programs.run(args);
        assert!(programs.said().contains(&"b".into()), "{args:?}: {doc:#}");
        assert_ne!(exit, 0, "{args:?}: {doc:#}");
    }
}

/// Fastgate before 0.7.3 takes a pass by its key alone, from a folder of its own on the same home. It
/// hears of no red end in a newer one.
#[test]
fn a_red_leaves_no_pass_for_an_older_fastgate() {
    let Some(programs) = Programs::new(Some(EVERY)) else {
        return;
    };
    assert_eq!(programs.ran(&["--no-cache"]), ["a", "b"]);
    let builds = programs.project.folders().pop().expect("a build folder");
    let older = builds.with_file_name("passes");
    fs::create_dir_all(&older).expect("a folder");
    fs::write(older.join("0f"), "").expect("write");
    assert_eq!(programs.ran(&["--no-cache"]), ["a", "b"]);
    assert!(older.join("0f").exists(), "every test passed");
    programs.edit("part_b.c", "int part_b(void) { return 2; }\n");
    assert_eq!(programs.run(&["--no-cache"]).1, 1);
    assert!(!older.join("0f").exists());
}
