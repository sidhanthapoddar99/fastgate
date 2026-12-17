//! A test that writes an ignored file: a write during the run, an excluded file it removes, and a
//! file it writes and reads back, which keeps a pass only where the config says the run writes it.

use super::super::left_behind::left;
use super::{project, run};
use crate::common::{Sample, commit};
use serde_json::Value;

#[test]
fn ignored_open_during_a_rewrite_cannot_stamp_the_later_bytes() {
    let sample = project("web/input");
    let file = sample.dir.path().join("fastgate.toml");
    let config = crate::common::project_text(file).unwrap().replace(
        r#"["cat", "web/input"]"#,
        r#"["sh", "-c", "cat web/dist/input && echo later >> web/dist/input"]"#,
    );
    sample.write("fastgate.toml", &config);
    sample.write(".gitignore", "/web/dist/\n");
    sample.write("web/dist/input", "before");
    commit(sample.dir.path(), "rewrite omitted input");
    for _ in 0..2 {
        let doc = run(&sample, "fresh");
        let why = doc["targets"][0]["cache"]["why"].as_str().unwrap();
        assert!(
            why.contains("web/dist/input") && why.contains("changed"),
            "{doc}"
        );
    }
}

#[test]
fn excluded_output_can_be_reopened_and_removed_during_the_test() {
    let sample = project("web/input");
    let path = sample.dir.path().join("fastgate.toml");
    let cmd = r#"["sh", "-ec", "echo query > web/data/queries.active && cat web/data/queries.active && rm web/data/queries.active"]"#;
    let config = crate::common::project_text(path)
        .unwrap()
        .replace(r#"["cat", "web/input"]"#, cmd);
    sample.write(
        "fastgate.toml",
        &format!("[cache]\nexclude = ['data']\n{config}"),
    );
    sample.write(".gitignore", "/web/data/\n");
    sample.write("web/data/prior", "old");
    commit(sample.dir.path(), "excluded test state");
    run(&sample, "fresh");
    sample.write("web/data/prior", "new");
    run(&sample, "reused");
    sample.write("web/input", "new");
    run(&sample, "fresh");
}

const OUTPUT: &str = "web/types/vendor/test.d.ts";

/// The project whose `ui` writes [`OUTPUT`] and reads it back, the same bytes on every run, with
/// `extra` added to its target table.
fn writes_then_reads(extra: &str) -> Sample {
    let sample = project("web/input");
    let file = sample.dir.path().join("fastgate.toml");
    let config = crate::common::project_text(file)
        .unwrap()
        .replace(
            r#"["cat", "web/input"]"#,
            &format!(r#"["sh", "-ec", "mkdir -p web/types/vendor && cat web/input > {OUTPUT} && cat {OUTPUT}"]"#),
        )
        .replace("[target.ui]\n", &format!("[target.ui]\n{extra}"));
    sample.write("fastgate.toml", &config);
    sample.write(".gitignore", "/web/types/\n");
    commit(
        sample.dir.path(),
        "write generated declarations before reading them",
    );
    sample
}

fn stored(doc: &Value) -> bool {
    let why = doc["targets"][0]["cache"]["why"]
        .as_str()
        .unwrap_or_default();
    why.contains("was stored")
}

/// The test writes an ignored file and reads it back. Where the file is new, nothing was there to
/// read, so the pass is stored. Where an earlier run left it, the watch cannot tell the test's own
/// write from another program's, so the run stores no pass and names both settling lines, and the
/// earlier pass stays. A committed `[cache] exclude` of its folder then stores and reuses.
#[test]
fn an_ignored_file_a_test_writes_over_and_reads_back_needs_an_exclude_or_rewrites() {
    let sample = writes_then_reads("");
    assert!(stored(&run(&sample, "fresh")));
    run(&sample, "reused");
    sample.write("admin/input", "second");
    let doc = run(&sample, "fresh");
    assert!(!stored(&doc), "{doc}");
    let warning = doc["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == "FG6038");
    let cause = warning
        .and_then(|d| d["cause"].as_str())
        .unwrap_or_else(|| panic!("{doc}"));
    let rewrites = format!("[target.ui]\nrewrites = [\"{OUTPUT}\"]");
    assert!(
        cause.contains(OUTPUT) && cause.contains(&rewrites),
        "{cause}"
    );
    let name = cause
        .split("add `")
        .nth(1)
        .and_then(|rest| rest.split('`').next());
    let name = name
        .filter(|_| cause.contains("to `[cache] exclude`"))
        .unwrap_or_else(|| panic!("{cause}"));
    sample.write("admin/input", "first");
    run(&sample, "reused");
    let file = sample.dir.path().join("fastgate.toml");
    let config = crate::common::project_text(file).unwrap();
    sample.write(
        "fastgate.toml",
        &format!("[cache]\nexclude = ['{name}']\n{config}"),
    );
    commit(sample.dir.path(), "the generated declarations are a cache");
    sample.write("admin/input", "second");
    assert!(stored(&run(&sample, "fresh")));
    run(&sample, "reused");
}

/// The same bytes written on every run: a committed `rewrites` line for the file stores the pass
/// on a later fresh run too, and the next run reuses it. The line puts the file in the key, and
/// the file the first run created stands as that run left it, so the second run reuses too.
#[test]
fn an_ignored_file_a_test_writes_over_with_the_same_bytes_keeps_a_declared_pass() {
    let sample = writes_then_reads(&format!("rewrites = [\"{OUTPUT}\"]\n"));
    let doc = run(&sample, "fresh");
    assert!(stored(&doc), "{doc}");
    // The next run reuses, so the first one warns of nothing it left.
    assert!(left(&doc).is_empty(), "{doc}");
    run(&sample, "reused");
    sample.write("admin/input", "second");
    let doc = run(&sample, "fresh");
    assert!(stored(&doc), "{doc}");
    run(&sample, "reused");
}

/// The `front` boundary of [`project`], running `command`, that says it writes `rewrites` again.
fn rewriting(sample: &Sample, command: &str, rewrites: Option<&str>) {
    let file = sample.dir.path().join("fastgate.toml");
    let mut config = crate::common::project_text(file)
        .unwrap()
        .replace(r#"["cat", "web/input"]"#, command);
    if let Some(path) = rewrites {
        let paths = "paths = [\"web/**\", \"admin/**\", \"overlap/**\"]\n";
        config = config.replacen(paths, &format!("{paths}rewrites = [\"{path}\"]\n"), 1);
    }
    sample.write("fastgate.toml", &config);
}

/// A test that reads an ignored file and writes it back the same may have read other bytes in
/// between, so only a boundary that says its run writes the file keeps the pass.
#[test]
fn ignored_input_rewritten_with_the_same_bytes_keeps_a_pass_only_when_declared() {
    let command = r#"["sh", "-ec", "cat web/types/vendor/header && cat web/input > web/types/vendor/header && cat web/types/vendor/header"]"#;
    for declared in [None, Some("web/types/vendor/header")] {
        let sample = project("web/input");
        rewriting(&sample, command, declared);
        sample.write(".gitignore", "/web/types/\n");
        sample.write("web/types/vendor/header", "first");
        commit(
            sample.dir.path(),
            "generate identical declarations after checking them",
        );
        let why = |doc: &Value| {
            doc["targets"][0]["cache"]["why"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        if declared.is_none() {
            for _ in 0..3 {
                let doc = run(&sample, "fresh");
                assert!(why(&doc).contains("web/types/vendor/header"), "{doc}");
                assert!(!why(&doc).contains("was stored"), "{doc}");
            }
            continue;
        }
        let first = run(&sample, "fresh");
        assert!(why(&first).contains("was stored"), "{first}");
        run(&sample, "reused");
        sample.write("web/types/vendor/header", "other");
        let changed = run(&sample, "fresh");
        assert!(why(&changed).contains("changed during"), "{changed}");
        // The run put back the bytes of the first run, whose pass holds for them.
        run(&sample, "reused");
    }
}

/// A file too large for a starting digest proves nothing either, and a declared one counts by its
/// content, so its hit needs no watch.
#[test]
fn an_oversized_ignored_rewrite_keeps_a_pass_only_when_declared() {
    let command = r#"["sh", "-ec", "head -c1 web/dist/data >/dev/null && printf x | dd of=web/dist/data conv=notrunc status=none"]"#;
    for declared in [None, Some("web/dist/data")] {
        let sample = project("web/input");
        rewriting(&sample, command, declared);
        sample.write(".gitignore", "/web/dist/\n");
        sample.write("web/dist/data", "x");
        std::fs::OpenOptions::new()
            .write(true)
            .open(sample.dir.path().join("web/dist/data"))
            .unwrap()
            .set_len((8 << 20) + 1)
            .unwrap();
        commit(sample.dir.path(), "large ignored output");
        if declared.is_none() {
            for _ in 0..3 {
                let doc = run(&sample, "fresh");
                let why = doc["targets"][0]["cache"]["why"].as_str().unwrap();
                assert!(
                    why.contains("web/dist/data") && !why.contains("was stored"),
                    "{doc}"
                );
            }
            continue;
        }
        run(&sample, "fresh");
        let hit = run(&sample, "reused");
        assert!(
            !hit["stages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| s["name"] == "cache_input_watch")
        );
    }
}
