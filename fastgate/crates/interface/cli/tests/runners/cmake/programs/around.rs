//! A program's pass answers only where the target's own pass could, also where a `wrap` sets a
//! part of what the programs meet, and no edit of a file that a program does not read takes it
//! away.

use super::super::project::ALONE;
use super::{CHANGED_A, Programs};
use crate::common::{commit, guard_off, write_script};
use std::fs;

/// The `wrap` stays the same, and so does each program. Only a file outside the checkout says what
/// the programs find in their environment, as with a version manager and its settings.
#[test]
fn a_variable_that_the_wrap_sets_to_another_value_runs_every_program() {
    if guard_off() {
        return;
    }
    let Some(programs) = Programs::new() else {
        return;
    };
    let tools = programs.project.tools.path();
    let (wrap, flavour) = (tools.join("around"), tools.join("flavour"));
    let sets = format!("FLAVOUR=$(cat '{}')", flavour.display());
    let script = format!("#!/bin/sh\n{sets}\nexport FLAVOUR\nexec \"$@\"\n");
    write_script(&wrap, &script);
    fs::write(&flavour, "sweet").expect("write");
    let source = super::test("b").replace(
        "  return part_b()",
        "  if (getenv(\"FLAVOUR\")[1] == 'o') return 1;\n  return part_b()",
    );
    programs.edit("test_b.c", &source);
    let wrap_yaml = format!("    wrap: ['{}']\n", wrap.display());
    programs.config(ALONE, "", "", &wrap_yaml);
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    programs.edit("part_a.c", CHANGED_A);
    assert_eq!(programs.ran(&[]), ["a"], "the `wrap` sets what it did");

    fs::write(&flavour, "sour").expect("write");
    let (doc, exit) = programs.run(&[]);
    // `b` failed beside `a`, so it ran once more alone.
    assert_eq!(programs.said(), ["a", "b", "b"], "{doc:#}");
    assert_eq!(exit, 1, "{doc:#}");
}

/// The state of Git counts for a `wrap` that asks it, and each commit moves it. It says nothing of
/// a program that stays the same.
#[test]
fn a_commit_takes_no_pass_away_from_a_program_under_a_wrap_that_asks_git() {
    if guard_off() {
        return;
    }
    let Some(programs) = Programs::new() else {
        return;
    };
    programs.edit("around.sh", "git rev-parse HEAD >&2\nexec \"$@\"\n");
    programs.config(
        ALONE,
        "",
        "",
        "    wrap: [sh, around.sh]\n    data-readers:\n      around.sh: []\n",
    );
    commit(programs.project.sample.dir.path(), "A config");
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    programs.edit("part_a.c", CHANGED_A);
    commit(programs.project.sample.dir.path(), "An edit");
    assert_eq!(programs.ran(&[]), ["a"]);
}
