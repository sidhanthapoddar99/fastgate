//! Files that Git ignores and a check still reads.

use super::{commands, commit, fixture, fs, gate, guard_off, statuses, unit_at};
use crate::common::Sample;

/// The gate fixture with a lint command that reads `app/gen/schema.txt`, which Git ignores and
/// which is the one file of the command's boundary.
fn with_ignored_input() -> Sample {
    let sample = fixture();
    let root = sample.dir.path();
    unit_at(&sample, "schema", "lint", "app/gen/schema.txt");
    crate::common::write(root, ".gitignore", "app/gen/\n");
    crate::common::write(root, ".fastignore", "!/app/gen/**\n");
    commit(root, "a lint command over an ignored schema");
    sample
}

#[test]
fn a_changed_ignored_input_selects_its_command() {
    if guard_off() {
        return;
    }
    let sample = with_ignored_input();
    let root = sample.dir.path();
    fs::create_dir_all(root.join("app/gen")).unwrap();
    fs::write(root.join("app/gen/schema.txt"), "ok\n").unwrap();
    let doc = gate(&sample, &[], 0);
    assert!(
        commands(&doc, 0).contains(&"schema.ok".to_owned()),
        "{doc:#}"
    );

    fs::write(root.join("app/gen/schema.txt"), "bad\n").unwrap();
    let status = fastgate_base::test_git::command(root)
        .args(["status", "--porcelain"])
        .output()
        .unwrap();
    assert!(status.stdout.is_empty(), "Git shows no change");
    let doc = gate(&sample, &["--delta", "HEAD"], 1);
    assert_eq!(statuses(&doc)[0], "failed", "{doc:#}");
    assert_eq!(commands(&doc, 0), ["schema.ok"], "{doc:#}");
}

#[test]
fn a_new_ignored_input_selects_its_command() {
    if guard_off() {
        return;
    }
    let sample = with_ignored_input();
    let root = sample.dir.path();
    fs::create_dir_all(root.join("app/gen")).unwrap();
    fs::write(root.join("app/gen/schema.txt"), "bad\n").unwrap();
    let doc = gate(&sample, &["--delta", "HEAD"], 1);
    assert_eq!(statuses(&doc)[0], "failed", "{doc:#}");
    assert_eq!(commands(&doc, 0), ["schema.ok"], "{doc:#}");
}

#[test]
fn an_ignored_input_selects_every_command_of_its_boundary() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    // One command wants the schema to be there, and the other one, which keeps no pass, wants every
    // field in it.
    let schema = "paths: [app/gen/schema.txt]\ncustom:\n  \
                  valid: { type: lint, run: [test, -s, app/gen/schema.txt], reads: [] }\n  \
                  compatible: { type: lint, run: [/bin/sh, -c, '! grep -q removed app/gen/schema.txt'] }\n";
    sample.write(".fastgate/boundaries/schema.yaml", schema);
    crate::common::write(root, ".gitignore", "app/gen/\n");
    crate::common::write(root, ".fastignore", "!/app/gen/**\n");
    commit(root, "two checks of a schema");
    fs::create_dir_all(root.join("app/gen")).unwrap();
    fs::write(root.join("app/gen/schema.txt"), "field removed\n").unwrap();
    let doc = gate(&sample, &["--delta", "HEAD"], 1);
    assert_eq!(statuses(&doc)[0], "failed", "{doc:#}");
    let mut ran = commands(&doc, 0);
    ran.sort();
    assert_eq!(ran, ["schema.compatible", "schema.valid"], "{doc:#}");
}

#[test]
fn an_ignored_input_of_a_boundary_selects_its_type_check() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    // `app.tests` counts the generated `app/b.ts`, which Git ignores, and tsc checks it too.
    crate::common::write(root, ".fastignore", "!/app/b.ts\n");
    crate::common::write(root, ".gitignore", "app/b.ts\n");
    commit(root, "the tests count a generated module");
    fs::write(root.join("app/b.ts"), "export const broken = '';").unwrap();
    let doc = gate(&sample, &["--delta", "HEAD"], 1);
    assert_eq!(statuses(&doc)[1], "failed", "{doc:#}");
    assert!(doc.to_string().contains("TS2322"), "{doc:#}");
    assert!(
        root.join(".git/tsc.checks").exists(),
        "tsc checked: {doc:#}"
    );
}
