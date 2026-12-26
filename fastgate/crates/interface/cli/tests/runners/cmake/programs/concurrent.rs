//! Concurrent edits and publish guards for per-program passes: a data file edited while a program
//! runs must never leave a pass under the old file's key, while an edit to a build-read-only source
//! file keeps passes stored; `verify_outputs_kept` and `moves_each_run` withhold program rows too.

use super::super::project::{ALONE, passes};
use super::{CHANGED_A, Programs};
use crate::common::commit;
use std::fs;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

/// Spawns a thread that waits for `waiting` to appear, runs `edit`, and then creates `go`.
fn while_running(
    waiting: std::path::PathBuf,
    go: std::path::PathBuf,
    edit: impl FnOnce() + Send + 'static,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let limit = Instant::now() + Duration::from_secs(15);
        while !waiting.exists() && Instant::now() < limit {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(waiting.exists(), "test program never reached wait point");
        edit();
        fs::write(&go, "go\n").expect("signal go");
    })
}

/// C snippet that creates `waiting` and polls until `go` exists.
fn wait_code(waiting: &Path, go: &Path) -> String {
    format!(
        "  {{ FILE *w = fopen(\"{}\", \"w\"); if (w) fclose(w); }}\n  \
         for (int i = 0; i < 3000; i++) {{\n    \
           FILE *g = fopen(\"{}\", \"r\");\n    \
           if (g) {{ fclose(g); break; }}\n    \
           struct timespec ts = {{0, 5000000}};\n    \
           nanosleep(&ts, NULL);\n  }}\n",
        waiting.display(),
        go.display()
    )
}

/// Data file X starts wrong, is edited to good while `b` runs (so Run 1 passes), then put back to
/// wrong: Run 2 must run `b` and fail, never answer green under old X's key.
#[test]
fn a_data_file_edited_while_a_program_runs_stores_no_pass() {
    let Some(programs) = Programs::new() else {
        return;
    };
    let root = programs.project.sample.dir.path();
    let tools = programs.project.tools.path();
    let (waiting, go) = (tools.join("waiting"), tools.join("go"));
    let data = root.join("notes/b.txt");
    programs.edit("notes/b.txt", "bad\n");
    let source = format!(
        "#define _POSIX_C_SOURCE 199309L\n#include <time.h>\n{}",
        super::test("b").replace(
            "  return part_b() == 1 ? 0 : 1;",
            &format!(
                "{}  FILE *it = fopen(\"{}\", \"r\");\n  \
                 int ok = it && fgetc(it) == 'g';\n  \
                 if (it) fclose(it);\n  \
                 return (part_b() == 1 && ok) ? 0 : 1;",
                wait_code(&waiting, &go),
                data.display()
            ),
        )
    );
    programs.edit("test_b.c", &source);
    commit(root, "b waits then reads notes/b.txt");

    let edit_path = data.clone();
    let handle = while_running(waiting.clone(), go.clone(), move || {
        fs::write(&edit_path, "good\n").expect("edit data to good");
    });
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    handle.join().expect("editor thread");

    // Put X back to bad and run again: `b` must run and fail (no wrong green from Run 1).
    programs.edit("notes/b.txt", "bad\n");
    let (doc, exit) = programs.run(&[]);
    assert_eq!(exit, 1, "must not answer green under old bad X: {doc:#}");
    assert!(
        programs.said().contains(&"b".to_owned()),
        "b must run when X was edited during Run 1: {doc:#}"
    );
}

/// Editing a source file that only the build read (`part_a.c`) while tests run must NOT withhold
/// program passes: the programs were already linked before tests started.
#[test]
fn a_build_read_source_edited_while_tests_run_still_stores_program_passes() {
    let Some(programs) = Programs::new() else {
        return;
    };
    let root = programs.project.sample.dir.path();
    let tools = programs.project.tools.path();
    let (waiting, go) = (tools.join("waiting"), tools.join("go"));
    let source = format!(
        "#define _POSIX_C_SOURCE 199309L\n#include <time.h>\n{}",
        super::test("a").replace(
            "  return part_a() == 1 ? 0 : 1;",
            &format!(
                "{}  return part_a() == 1 ? 0 : 1;",
                wait_code(&waiting, &go)
            ),
        )
    );
    programs.edit("test_a.c", &source);
    commit(root, "a waits so agent can edit part_a.c");

    let source_path = root.join("part_a.c");
    let handle = while_running(waiting, go, move || {
        fs::write(&source_path, CHANGED_A).expect("edit build-read source");
    });
    assert_eq!(programs.ran(&[]), ["a", "b"]);
    handle.join().expect("editor thread");

    // Run 2 over the edited `part_a.c`: `b` must keep its pass from Run 1.
    assert_eq!(
        programs.ran(&[]),
        ["a"],
        "editing build-read part_a.c while tests ran must not withhold b's pass"
    );
}

/// A recipe-made output mutated and restored to the same bytes during a run trips
/// `verify_outputs_kept`, which must also withhold program rows.
#[test]
fn a_recipe_output_mutated_and_restored_while_tests_run_keeps_no_program_pass() {
    let Some(programs) = Programs::new() else {
        return;
    };
    let root = programs.project.sample.dir.path();
    programs.edit("gen.in", "good\n");
    let made = root.join("made/data.txt");
    let recipe = "\
reads: [gen.in]
writes: [made/data.txt]
run: [sh, -c, 'mkdir -p made && cp gen.in made/data.txt']
";
    let ran = programs.ran.display();
    let boundary = format!(
        "language: c\npaths: ['**']\ncase-limit: 20s\n\
         env: {{ RAN: '{ran}' }}\ntest:\n  unit:\n    recipes: [gen]\n"
    );
    programs.project.sample.config(&[
        ("boundaries/c.yaml", &boundary),
        ("languages/c.yaml", ALONE),
        ("recipes/gen.yaml", recipe),
    ]);
    // `b` mutates `made/data.txt` then restores its exact bytes (same content, moved mtime).
    let mutate = format!(
        "#include <unistd.h>\n{}",
        super::test("b").replace(
            "  return part_b() == 1 ? 0 : 1;",
            &format!(
                "  usleep(20000);\n  \
                 FILE *m = fopen(\"{p}\", \"w\"); fputs(\"tmp\\n\", m); fclose(m);\n  \
                 m = fopen(\"{p}\", \"w\"); fputs(\"good\\n\", m); fclose(m);\n  \
                 return part_b() == 1 ? 0 : 1;",
                p = made.display()
            ),
        )
    );
    programs.edit("test_b.c", &mutate);
    commit(root, "recipe output mutated and restored by b");

    assert_eq!(programs.ran(&[]), ["a", "b"]);
    programs.edit("part_a.c", CHANGED_A);
    assert_eq!(
        programs.ran(&[]),
        ["a", "b"],
        "verify_outputs_kept refused the run, so b must keep no program pass"
    );
}

/// When an earlier target moves a counted file every run (`moves_each_run`), program rows must be
/// withheld alongside the target pass.
#[test]
fn a_moving_file_that_refuses_the_target_pass_keeps_no_program_pass() {
    let Some(programs) = Programs::new() else {
        return;
    };
    let root = programs.project.sample.dir.path();
    let ran = programs.ran.display();
    let boundary = format!(
        "language: c\npaths: ['**']\ncase-limit: 20s\n\
         env: {{ RAN: '{ran}' }}\n\
         custom:\n  writer:\n    type: check\n    run: [sh, -c, 'echo x >> notes/b.txt']\n    reuse: false\n\
         test:\n  unit:\n    parallel: true\n"
    );
    programs.project.config(&boundary, ALONE);
    programs.project.sample.machine("cpu=1 memory=1GiB");
    commit(root, "writer moves notes/b.txt before c.unit");

    let run_both = || {
        let _ = fs::remove_file(&programs.ran);
        programs.project.run(&["c.writer", "c.unit"])
    };
    // Run 1: primes pass for c.unit.
    passes(&run_both());
    // Run 2: c.unit is reused at start, writer mutates notes/b.txt -> pass taken back (`files_move`).
    assert_eq!(run_both().1, 3);
    // Ensure writer runs first in Run 3 so c.unit sees `began != before` and `moves_each_run` fires.
    let home = fastgate_store::Home::open(&fastgate_store::Located {
        path: programs.project.sample.home.path().join("fastgate"),
        source: fastgate_store::Source::Variable,
    })
    .unwrap();
    fastgate_analytics::Store::open(&home)
        .unwrap()
        .batch(|tx| {
            tx.execute(
                "UPDATE target_run SET wall_ns = 60000000000 WHERE target = 'c.writer'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let (doc3, exit3) = run_both();
    passes(&(doc3.clone(), exit3));
    let unit3 = doc3["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "c.unit")
        .expect("c.unit");
    assert!(
        unit3["cache"]["why"]
            .as_str()
            .unwrap_or_default()
            .contains("changed after the run began"),
        "expected moves_each_run on Run 3: {unit3:#}"
    );
    // Run 4: edit part_a.c and run c.unit alone — `b` must NOT reuse a pass from Run 3.
    programs.edit("part_a.c", CHANGED_A);
    assert_eq!(
        programs.ran(&[]),
        ["a", "b"],
        "moves_each_run refused Run 3, so b must keep no program pass"
    );
}
