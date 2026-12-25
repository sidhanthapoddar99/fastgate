//! Which command units the gate selects on each rung: from the plan, with the files Git does not
//! show, from the tree as each rung finds it, and with a rung that has no native unit at all.

use super::command_units::{commands, unit, unit_at};
use super::{CONFIG, fifo, fixture, gate, guard_off, statuses, with_test_command};
use crate::common::busy::until_beside;
use crate::common::{LIGHT_JOBS, Sample, commit};
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Stdio;

/// The gate fixture's test target with a command unit as the only unit of the lint and the
/// typecheck rung.
fn command_only() -> Sample {
    let sample = fixture();
    let root = sample.dir.path();
    let tests = &CONFIG[..CONFIG.find("[target.app-lint]").unwrap()];
    let config = format!(
        "{tests}{}{}",
        unit("app-style", "lint", "style.txt"),
        unit("app-shapes", "typecheck", "shapes.txt"),
    );
    for file in ["style.txt", "shapes.txt"] {
        fs::write(root.join("app").join(file), "ok\n").unwrap();
    }
    crate::common::write(root, "fastgate.toml", &config);
    commit(root, "command units alone on lint and typecheck");
    sample
}

#[test]
fn a_rung_with_only_command_units_runs_them_in_every_mode() {
    if guard_off() {
        return;
    }
    let sample = command_only();
    let root = sample.dir.path();
    let doc = gate(&sample, &["--all"], 0);
    assert_eq!(statuses(&doc)[..2], ["passed", "passed"], "{doc:#}");
    assert_eq!(commands(&doc, 0), ["app-style"], "{doc:#}");
    assert_eq!(commands(&doc, 1), ["app-shapes"], "{doc:#}");

    fs::write(root.join("app/style.txt"), "bad\n").unwrap();
    let doc = gate(&sample, &["--changed"], 1);
    assert_eq!(statuses(&doc)[0], "failed", "{doc:#}");
    assert_eq!(commands(&doc, 0), ["app-style"], "{doc:#}");
    fs::write(root.join("app/style.txt"), "ok\n").unwrap();
    let doc = gate(&sample, &["--changed"], 0);
    assert_eq!(
        commands(&doc, 0),
        ["app-style"],
        "it was not green: {doc:#}"
    );

    fs::write(root.join("app/shapes.txt"), "bad\n").unwrap();
    commit(root, "a shape the typecheck command refuses");
    let doc = gate(&sample, &["--delta", "HEAD~1"], 1);
    assert_eq!(statuses(&doc)[..2], ["no-work", "failed"], "{doc:#}");
    assert_eq!(commands(&doc, 1), ["app-shapes"], "{doc:#}");

    fs::write(root.join("app/shapes.txt"), "ok\n").unwrap();
    // A source file still needs a checker of its own.
    fs::write(root.join("app/lint.py"), "value = 2\n").unwrap();
    let doc = gate(&sample, &["--changed"], 3);
    assert_eq!(statuses(&doc)[0], "could-not-run", "{doc:#}");
}

/// The gate fixture with a lint command that reads `app/gen/schema.txt`, which Git ignores and
/// the unit names in its own `reads`.
fn with_ignored_input() -> Sample {
    let sample = fixture();
    let root = sample.dir.path();
    let schema = unit_at("app-schema", "lint", "app/gen/schema.txt");
    crate::common::write(root, "fastgate.toml", &format!("{CONFIG}{schema}"));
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
    let doc = gate(&sample, &["--all"], 0);
    assert!(
        commands(&doc, 0).contains(&"app-schema".to_owned()),
        "{doc:#}"
    );

    fs::write(root.join("app/gen/schema.txt"), "bad\n").unwrap();
    let status = fastgate_base::test_git::command(root)
        .args(["status", "--porcelain"])
        .output()
        .unwrap();
    assert!(status.stdout.is_empty(), "Git shows no change");
    let doc = gate(&sample, &["--changed"], 1);
    assert_eq!(statuses(&doc)[0], "failed", "{doc:#}");
    assert_eq!(commands(&doc, 0), ["app-schema"], "{doc:#}");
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
    let doc = gate(&sample, &["--changed"], 1);
    assert_eq!(statuses(&doc)[0], "failed", "{doc:#}");
    assert_eq!(commands(&doc, 0), ["app-schema"], "{doc:#}");
}

/// The start of a unit's command that waits, after it writes `.git/ready`, until the gate's
/// [`paused`] releases it. It opens the pipe before it says it is ready, and the pipe is gone once
/// released, so a second run of the unit fails at once instead of waiting for a writer that never
/// comes.
pub(super) const WAITS: &str = "exec 3< .git/release; touch .git/ready; cat <&3 > /dev/null;";

/// A gate with `args` whose test rung waits until `between` has run; the check rung's command then
/// judges `layout/rules.txt`.
fn check_after_tests_pause(args: &[&str], between: impl FnOnce(&Path)) -> Value {
    let sample = fixture();
    let root = sample.dir.path();
    let tests = with_test_command(&format!("{WAITS} test \\\"$(cat verdict.txt)\\\" = pass"));
    let config = tests + &unit_at("layout", "check", "layout/rules.txt");
    fs::create_dir(root.join("layout")).unwrap();
    fs::write(root.join("layout/rules.txt"), "ok\n").unwrap();
    crate::common::write(root, "fastgate.toml", &config);
    commit(root, "a check command in a boundary of its own");
    // Only the test target's boundary changed when the gate starts.
    fs::write(root.join("app/note.txt"), "a note\n").unwrap();
    paused(&sample, args, between)
}

/// A gate of `sample` with `args`, one unit of which [`WAITS`] until `between` has run.
pub(super) fn paused(sample: &Sample, args: &[&str], between: impl FnOnce(&Path)) -> Value {
    let root = sample.dir.path();
    let release = root.join(".git/release");
    let ready = root.join(".git/ready");
    let _ = fs::remove_file(&ready);
    fifo(&release);
    // Held open for reading and writing, so neither side's open waits; the test's `cat` ends
    // when this end closes.
    let barrier = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&release)
        .unwrap();
    let mut words = vec!["gate", "--json"];
    words.extend_from_slice(args);
    let mut child = sample
        .command()
        .args(&words)
        .env(LIGHT_JOBS.0, LIGHT_JOBS.1)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    until_beside(&mut child, "the test rung started", || ready.is_file());
    between(root);
    fs::remove_file(&release).unwrap();
    drop(barrier);
    let out = child.wait_with_output().unwrap();
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn the_check_rung_selects_from_the_tree_it_finds() {
    if guard_off() {
        return;
    }
    let doc = check_after_tests_pause(&["--changed"], |root| {
        fs::write(root.join("layout/rules.txt"), "bad\n").unwrap();
    });
    assert_eq!(doc["exit_code"], 1, "{doc:#}");
    assert_eq!(statuses(&doc)[3], "failed", "{doc:#}");
    assert_eq!(commands(&doc, 3), ["layout"], "{doc:#}");
}

#[test]
fn a_commit_during_the_tests_keeps_the_gate_base() {
    if guard_off() {
        return;
    }
    for args in [&["--changed"][..], &["--delta", "HEAD"]] {
        let doc = check_after_tests_pause(args, |root| {
            fs::write(root.join("layout/rules.txt"), "bad\n").unwrap();
            commit(root, "the bad layout, committed while the tests ran");
        });
        assert_eq!(doc["exit_code"], 1, "{args:?}: {doc:#}");
        assert_eq!(statuses(&doc)[3], "failed", "{args:?}: {doc:#}");
        assert_eq!(commands(&doc, 3), ["layout"], "{args:?}: {doc:#}");
    }
}

/// Two check commands that one file selects, the narrow one covered by the broad one.
fn with_covered_check() -> Sample {
    let sample = fixture();
    let root = sample.dir.path();
    let broad = unit_at("broad", "check", "layout/rules.txt");
    let narrow = "\n[target.narrow]\nboundary = 'lane-broad'\nrunner = \"command\"\nrung = \"check\"\ncommand = [\"/bin/sh\", \"-c\", \"exit 1\"]\ncache-inputs = \"declared\"\nreads = [\"layout/rules.txt\"]\ncovered-by = [\"broad\"]\n";
    fs::create_dir(root.join("layout")).unwrap();
    fs::write(root.join("layout/rules.txt"), "ok\n").unwrap();
    crate::common::write(root, "fastgate.toml", &format!("{CONFIG}{broad}{narrow}"));
    commit(root, "a check command another covers");
    sample
}

#[test]
fn a_command_gives_way_to_the_command_that_covers_it_in_every_mode() {
    if guard_off() {
        return;
    }
    let sample = with_covered_check();
    let doc = gate(&sample, &["--all"], 0);
    assert_eq!(commands(&doc, 3), ["broad"], "{doc:#}");
    fs::write(sample.dir.path().join("layout/rules.txt"), "ok \n").unwrap();
    let doc = gate(&sample, &["--changed"], 1);
    assert_eq!(commands(&doc, 3), ["broad"], "{doc:#}");
}

#[test]
fn a_rung_takes_the_time_of_its_commands() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let slow = "\n[target.slow]\nboundary = 'lane-app-tests'\nrunner = \"command\"\nrung = \"check\"\ncommand = [\"/bin/sh\", \"-c\", \"sleep 1\"]\ncache-inputs = \"declared\"\nreads = [\"verdict.txt\"]\n";
    crate::common::write(root, "fastgate.toml", &format!("{CONFIG}{slow}"));
    commit(root, "a slow check command");
    let doc = gate(&sample, &["--all"], 0);
    assert_eq!(commands(&doc, 3), ["slow"], "{doc:#}");
    let took = doc["rungs"][3]["elapsed_ms"].as_u64().unwrap();
    assert!(took >= 1000, "the check rung took {took} ms: {doc:#}");
}

/// The gate fixture with Ruff's config, `app/ruff.toml`, in a boundary of its own, and a lint
/// command among the sources that follows Ruff and holds the config to `line-length = 100`. Only
/// Ruff's discovery of its config reaches the command. `extra` is added to the command's table.
fn with_config_policy(extra: &str) -> Sample {
    let sample = fixture();
    let root = sample.dir.path();
    let sources =
        r#"paths = ["verdict.txt", "app/ruff", "app/tsc", "app/*.py", "app/*.ts", "app/*.json"]"#;
    let config = CONFIG.replacen(r#"paths = ["verdict.txt", "app/**"]"#, sources, 1);
    let policy = format!(
        "\n[boundary.ruff-config]\npaths = [\"app/ruff.toml\"]\n[target.ruff-policy]\nboundary = 'lane-app-tests'\nrunner = \"command\"\nrung = \"lint\"\nfollows = [\"app-lint\"]\ncommand = [\"grep\", \"-q\", \"line-length = 100\", \"app/ruff.toml\"]\ncache-inputs = \"declared\"\nreads = [\"app/lint.py\"]\n{extra}"
    );
    crate::common::write(root, "fastgate.toml", &format!("{config}{policy}"));
    fs::write(root.join("app/ruff.toml"), "line-length = 100\n").unwrap();
    commit(root, "a policy on Ruff's config");
    sample
}

#[test]
fn a_command_that_follows_a_native_unit_runs_when_only_its_config_changed() {
    if guard_off() {
        return;
    }
    let covered = "covered-by = [\"app-lint\"]\n";
    for (extra, mode) in [("", &["--changed"][..]), (covered, &["--delta", "HEAD~1"])] {
        let sample = with_config_policy(extra);
        let root = sample.dir.path();
        fs::write(root.join("app/ruff.toml"), "line-length = 200\n").unwrap();
        if mode[0] == "--delta" {
            commit(root, "a Ruff setting the policy forbids");
        }
        let base = mode.get(1).unwrap_or(&"HEAD");
        let (plan, _) = sample.json(&["plan", "--changed", base, "--rung", "lint"]);
        // The plan names a command that a planned check covers in a list of its own.
        let list = if extra.is_empty() {
            "targets"
        } else {
            "covered"
        };
        for (list, name) in [("targets", "\"app-lint\""), (list, "\"ruff-policy\"")] {
            let named = plan[list].to_string();
            assert!(named.contains(name), "{extra}{plan:#}");
        }
        let doc = gate(&sample, mode, 1);
        assert_eq!(statuses(&doc)[0], "failed", "{extra}{doc:#}");
        assert_eq!(commands(&doc, 0), ["ruff-policy"], "{extra}{doc:#}");
    }
}

#[test]
fn a_command_on_each_lint_rung_is_never_both_run_and_left_out() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    let config = format!(
        "{CONFIG}{}{}",
        unit("app-style", "lint", "style.txt"),
        unit("app-layout", "format", "layout.txt"),
    );
    for file in ["style.txt", "layout.txt"] {
        fs::write(root.join("app").join(file), "ok\n").unwrap();
    }
    crate::common::write(root, "fastgate.toml", &config);
    commit(root, "a lint and a format command");
    let doc = gate(&sample, &["--all"], 0);
    let ran = commands(&doc, 0);
    assert_eq!(ran, ["app-style", "app-layout"], "{doc:#}");
    let left = doc["rungs"][0]["details"]["commands"]["left_out"].to_string();
    assert!(
        left.contains("app-tests"),
        "the other targets are listed: {doc:#}"
    );
    for name in ran {
        assert!(
            !left.contains(&format!("\"{name}\"")),
            "{name} is listed as left out: {doc:#}"
        );
    }
}

/// A command on `rung` in the boundary that holds only Ruff's config, that follows Ruff, holds the
/// config to `line-length = 100` and keeps no pass.
fn config_follower(rung: &str) -> String {
    format!(
        "\n[target.ruff-policy-{rung}]\nboundary = 'ruff-config'\nrunner = \"command\"\nrung = \"{rung}\"\nfollows = [\"app-lint\"]\ncommand = [\"grep\", \"-q\", \"line-length = 100\", \"app/ruff.toml\"]\ncache-inputs = \"never\"\n"
    )
}

#[test]
fn a_native_config_change_selects_its_followers_on_every_rung() {
    if guard_off() {
        return;
    }
    for (rung, index, mode) in [
        ("typecheck", 1, &["--delta", "HEAD~1"][..]),
        ("check", 3, &["--changed"]),
    ] {
        let sample = fixture();
        let root = sample.dir.path();
        let sources = r#"paths = ["verdict.txt", "app/ruff", "app/tsc", "app/*.py", "app/*.ts", "app/*.json"]"#;
        let config = CONFIG.replacen(r#"paths = ["verdict.txt", "app/**"]"#, sources, 1);
        let boundary = "\n[boundary.ruff-config]\npaths = [\"app/ruff.toml\"]\n";
        let follower = config_follower(rung);
        crate::common::write(
            root,
            "fastgate.toml",
            &format!("{config}{boundary}{follower}"),
        );
        fs::write(root.join("app/ruff.toml"), "line-length = 100\n").unwrap();
        commit(root, "a policy on Ruff's config");
        let name = format!("ruff-policy-{rung}");

        fs::write(root.join("app/ruff.toml"), "line-length = 200\n").unwrap();
        if mode[0] == "--delta" {
            commit(root, "a Ruff setting the policy forbids");
        }
        let doc = gate(&sample, mode, 1);
        assert_eq!(statuses(&doc)[index], "failed", "{rung}: {doc:#}");
        assert_eq!(commands(&doc, index), [name.as_str()], "{rung}: {doc:#}");
    }
}

#[test]
fn an_ignored_input_selects_the_followers_of_its_reader() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    // The reader holds the schema to be present; its follower holds it to keep every field.
    let tables = "\n[boundary.schema]\npaths = [\"app/gen/schema.txt\"]\n[target.schema-valid]\nboundary = 'schema'\nrunner = \"command\"\nrung = \"lint\"\ncommand = [\"test\", \"-s\", \"app/gen/schema.txt\"]\ncache-inputs = \"declared\"\nreads = [\"app/gen/schema.txt\"]\n[target.schema-compatible]\nboundary = 'schema'\nrunner = \"command\"\nrung = \"lint\"\nfollows = [\"schema-valid\"]\ncommand = [\"/bin/sh\", \"-c\", \"! grep -q removed app/gen/schema.txt\"]\ncache-inputs = \"never\"\n";
    crate::common::write(root, "fastgate.toml", &format!("{CONFIG}{tables}"));
    crate::common::write(root, ".gitignore", "app/gen/\n");
    crate::common::write(root, ".fastignore", "!/app/gen/**\n");
    commit(root, "a schema check and its follower");
    fs::create_dir_all(root.join("app/gen")).unwrap();
    fs::write(root.join("app/gen/schema.txt"), "field removed\n").unwrap();
    let doc = gate(&sample, &["--changed"], 1);
    assert_eq!(statuses(&doc)[0], "failed", "{doc:#}");
    let mut ran = commands(&doc, 0);
    ran.sort();
    assert_eq!(ran, ["schema-compatible", "schema-valid"], "{doc:#}");
}

#[test]
fn an_ignored_input_of_a_test_selects_its_native_followers_whole() {
    if guard_off() {
        return;
    }
    let sample = fixture();
    let root = sample.dir.path();
    // `app-tests` counts the generated `app/b.ts`, which Git ignores; Ruff and tsc follow it.
    crate::common::write(root, ".fastignore", "!/app/b.ts\n");
    crate::common::write(root, ".gitignore", "app/b.ts\n");
    commit(root, "the tests count a generated module");
    fs::write(root.join("app/b.ts"), "export const broken = '';").unwrap();
    let doc = gate(&sample, &["--changed"], 1);
    assert_eq!(statuses(&doc)[..2], ["passed", "failed"], "{doc:#}");
    assert!(doc.to_string().contains("TS2322"), "{doc:#}");
    assert!(
        root.join(".git/tsc.checks").exists(),
        "tsc checked: {doc:#}"
    );
    // Ruff has no changed path to check, so it checks its whole scope.
    let ruff = fs::read_to_string(root.join(".git/ruff.calls")).unwrap_or_default();
    assert!(
        ruff.lines().any(|line| line.contains("lint.py")),
        "{ruff}\n{doc:#}"
    );
}
