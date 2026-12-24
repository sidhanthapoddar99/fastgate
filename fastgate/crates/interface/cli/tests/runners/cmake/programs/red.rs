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
