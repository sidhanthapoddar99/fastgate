//! Complete command runs with committed boundaries and observable file opens.

use crate::common::{Sample, commit, document};
use serde_json::Value;

fn project(file: &str) -> Sample {
    let sample = Sample::new();
    sample.write(
        "fastgate.toml",
        &format!(
            r#"
[boundary.front]
paths = ["web/**", "admin/**", "overlap/**"]
uses = ["shared"]
[boundary.back]
paths = ["api/**", "overlap/**"]
[boundary.shared]
paths = ["lib/**"]
[target.ui]
boundary = "front"
runner = "command"
command = ["cat", "{file}"]
[target.server]
boundary = "back"
runner = "command"
command = ["cat", "api/input"]
"#
        ),
    );
    for path in [
        "api/input",
        "web/input",
        "unowned.rs",
        "web/README.md",
        "admin/input",
        "lib/input",
        "overlap/input",
        "notes.md",
    ] {
        sample.write(path, "first");
    }
    commit(sample.dir.path(), "project boundaries");
    sample
}

fn run(sample: &Sample, expected: &str) -> Value {
    let out = sample
        .kept_command()
        .args(["run", "--json", "--cache", "ui"])
        .output()
        .unwrap();
    let (doc, exit) = document(&out);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["targets"][0]["cache"]["state"], expected, "{doc}");
    doc
}

/// No file Git lists is watched: the kernel names no reader, and another program, such as a
/// search over the checkout, may read any listed file while the test runs. A test that reads a
/// listed file outside its lane keeps its pass.
#[test]
fn a_read_of_a_listed_file_outside_the_lane_keeps_the_pass() {
    for file in ["api/input", "unowned.rs"] {
        let sample = project(file);
        let doc = run(&sample, "fresh");
        let why = doc["targets"][0]["cache"]["why"].as_str().unwrap();
        assert!(why.contains("was stored"), "{doc}");
        assert!(
            !doc["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == "FG2048"),
            "{doc}"
        );
        run(&sample, "reused");
    }
}

#[test]
fn boundary_veto_keeps_only_edits_outside_a_lane_and_its_dependencies() {
    let sample = project("web/input");
    run(&sample, "fresh");
    for path in ["api/input", "notes.md", "web/README.md", "api/added"] {
        sample.write(path, "other");
        run(&sample, "reused");
    }
    for path in ["admin/input", "web/input", "overlap/input", "lib/input"] {
        sample.write(path, "other");
        run(&sample, "fresh");
        run(&sample, "reused");
    }
}

/// Large ignored trees in the lane are watched whole while a test runs, and a hit watches
/// nothing, so neither run warns.
#[test]
fn large_ignored_trees_keep_the_pass_unwarned() {
    let sample = project("web/input");
    sample.write(".gitignore", "/web/dist/\n/web/build/\n");
    for dir in ["dist", "build"] {
        let name = format!("web/{dir}/nested/unread");
        sample.write(&name, "data");
        std::fs::OpenOptions::new()
            .write(true)
            .open(sample.dir.path().join(name))
            .unwrap()
            .set_len(257 << 20)
            .unwrap();
    }
    commit(sample.dir.path(), "ignore two large trees");
    for state in ["fresh", "reused"] {
        let doc = run(&sample, state);
        let warnings: Vec<_> = doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["code"] == "FG2051")
            .collect();
        assert!(warnings.is_empty(), "{doc}");
    }
}

#[test]
fn boundary_veto_sees_unlisted_small_tree_opens_but_ignores_tool_state() {
    for (path, expected) in [
        ("web/dist/deeper/data", "fresh"),
        ("web/.cache/deeper/data", "reused"),
    ] {
        let sample = project(path);
        sample.write(".gitignore", "/web/dist/\n/web/.cache/\n");
        sample.write(path, "data");
        commit(sample.dir.path(), "tool state and ignored folders");
        let doc = run(&sample, "fresh");
        if expected == "fresh" {
            assert!(
                doc["diagnostics"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|d| d["code"] == "FG2048" && d["cause"].as_str().unwrap().contains(path)),
                "{doc}"
            );
        }
        run(&sample, "reused");
        sample.write(path, "changed");
        run(&sample, expected);
    }
}

/// A run leaves no file of fastgate's own in the project, so a file there with a name like one of
/// fastgate's is a person's own, and an edit to it counts like any other.
#[test]
fn a_file_named_like_fastgates_own_counts_like_any_other() {
    let sample = project("web/input");
    let root = sample.dir.path();
    let files = [
        "web/.fastgate-notes.txt",
        "web/src/.fastgate-build-once/record",
        "web/custom/.fastgate-held/lock",
        "web/.fastgate-build-guard/unit",
        "web/.fastgate-settings/helper",
    ];
    for path in files {
        sample.write(path, "first");
    }
    let before = crate::common::build_notes::own_names(root, &[]);
    run(&sample, "fresh");
    run(&sample, "reused");
    assert_eq!(crate::common::build_notes::own_names(root, &[]), before);
    for path in files {
        sample.write(path, "second");
        run(&sample, "fresh");
        run(&sample, "reused");
    }
}

#[test]
fn boundary_veto_requires_the_exact_declaration_in_head() {
    let sample = project("web/README.md");
    run(&sample, "fresh");
    let config = sample.dir.path().join("fastgate.toml");
    let original = std::fs::read_to_string(&config).unwrap();
    let with_input = original.replace(
        "[boundary.front]",
        "[boundary.front]\ninclude = ['web/README.md']",
    );
    sample.write("fastgate.toml", &with_input);
    // Even a staged draft cannot authorize a scoped pass.
    crate::common::git(sample.dir.path(), &["add", "fastgate.toml"]);
    for _ in 0..2 {
        let result = run(&sample, "fresh");
        let reason = result["targets"][0]["cache"]["why"].as_str().unwrap();
        assert!(
            reason.contains("commit") && reason.contains("fastgate.toml"),
            "{result}"
        );
    }
    commit(sample.dir.path(), "reviewed include");
    run(&sample, "fresh");
    run(&sample, "reused");
    sample.write("web/README.md", "new input");
    run(&sample, "fresh");
}

#[test]
fn boundary_veto_reports_hidden_index_flags_even_on_a_pre_admission_hit() {
    let sample = project("web/input");
    crate::common::git(
        sample.dir.path(),
        &["update-index", "--assume-unchanged", "--", "api/input"],
    );
    for state in ["fresh", "reused"] {
        let out = sample
            .kept_command()
            .args(["run", "--json", "--cache", "ui", "--changed", "HEAD"])
            .output()
            .unwrap();
        let (doc, exit) = document(&out);
        assert_eq!(exit, 0, "{doc}");
        assert_eq!(doc["targets"][0]["cache"]["state"], state, "{doc}");
        assert!(
            doc["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == "FG3007"),
            "{doc}"
        );
    }
}

#[test]
fn changed_lane_keeps_its_pass_after_a_workspace_build() {
    let fixture = crate::execution::stage_timers::Fixture::new();
    fixture.run_json(&[], &[]);
    fixture
        .sample
        .write("alpha/src/lib.rs", "#[test] fn edited() {}\n");
    let run = || {
        let out = fixture
            .sample
            .kept_command()
            .args(["run", "--json", "--changed", "HEAD"])
            .output()
            .unwrap();
        let (doc, exit) = document(&out);
        assert_eq!(exit, 0, "{doc}");
        doc
    };
    let fresh = run();
    let next = run();
    assert_eq!(
        next["targets"][0]["cache"]["state"], "reused",
        "{fresh}\n{next}"
    );
    fixture.sample.write(
        "alpha/src/lib.rs",
        r#"
        #[test] fn outside() {
            std::fs::read("../beta/src/lib.rs").unwrap();
        }
    "#,
    );
    // A read of a listed file outside the lane is not watched, so it keeps the pass.
    let report = run();
    let why = report["targets"][0]["cache"]["why"]
        .as_str()
        .unwrap_or_default();
    assert!(!why.contains("beta/src/lib.rs"), "{report}");
    let next = run();
    assert_eq!(
        next["targets"][0]["cache"]["state"], "reused",
        "{report}\n{next}"
    );
}

/// A listed link in the lane to a folder of another lane: the files Git lists behind it count for
/// the target, and so does where it leads, so an edit behind it or a new destination reruns.
#[cfg(unix)]
#[test]
fn a_listed_folder_link_outside_the_boundary_counts_what_it_leads_to() {
    let sample = project("web/linked/input");
    let link = |to: &str| std::os::unix::fs::symlink(to, sample.dir.path().join("web/linked"));
    link("../api").unwrap();
    commit(sample.dir.path(), "link to a different lane");
    run(&sample, "fresh");
    run(&sample, "reused");
    sample.write("api/input", "second");
    run(&sample, "fresh");
    run(&sample, "reused");
    std::fs::remove_file(sample.dir.path().join("web/linked")).unwrap();
    link("../lib").unwrap();
    run(&sample, "fresh");
    run(&sample, "reused");
}

/// The project with the file at `path` read by `ui`, ignored where the `.gitignore` says.
fn ignored_input(path: &str) -> Sample {
    let sample = project(path);
    sample.write(".gitignore", "/api/unlisted/\n/web/dist/\n");
    sample.write(path, "first");
    commit(sample.dir.path(), "ignored input");
    sample
}

fn warned(doc: &Value, code: &str, path: &str) -> bool {
    let diagnostics = doc["diagnostics"].as_array().unwrap();
    diagnostics
        .iter()
        .any(|d| d["code"] == code && d["cause"].as_str().unwrap().contains(path))
}

/// A file in the lane that a test opened counts by its content: an edit that keeps the file's
/// size and time starts the target again, and so does removing it.
fn stamps_and_detects_restored_times(path: &str) {
    let sample = ignored_input(path);
    let doc = run(&sample, "fresh");
    assert!(warned(&doc, "FG2048", path), "{doc}");
    detects_restored_times(&sample, path);
}

/// After a first run of `ui` on `sample`, which reads `path`: a new file Git would add under a
/// built-in name is reused, an edit to `path` that keeps its size and time starts the target
/// again, and removing it fails the run.
fn detects_restored_times(sample: &Sample, path: &str) {
    run(sample, "reused");
    sample.write("web/vendor/unread.js", "unread");
    run(sample, "reused");
    let file = sample.dir.path().join(path);
    let mtime = file.metadata().unwrap().modified().unwrap();
    sample.write(path, "other");
    std::fs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(mtime)
        .unwrap();
    run(sample, "fresh");
    run(sample, "reused");
    std::fs::remove_file(file).unwrap();
    let output = sample
        .kept_command()
        .args(["run", "--json", "--cache", "ui"])
        .output()
        .unwrap();
    let (report, exit) = document(&output);
    assert_eq!(exit, 1, "{report}");
}

#[test]
fn an_ignored_file_in_the_lane_is_stamped_and_detects_restored_times() {
    stamps_and_detects_restored_times("web/dist/nested/file");
}

/// Only the target's reach is watched: its lane and the lanes it uses. A file outside it, an
/// ignored one in another lane or a listed one in no lane, gets no stamp, so the pass is stored
/// and an edit to it is reused.
#[test]
fn a_file_read_outside_the_reach_gets_no_stamp_and_keeps_the_pass() {
    for path in ["api/unlisted/input", "notes.md"] {
        let sample = ignored_input(path);
        let doc = run(&sample, "fresh");
        assert!(!warned(&doc, "FG2048", path), "{path}: {doc}");
        assert!(!warned(&doc, "FG6038", path), "{path}: {doc}");
        run(&sample, "reused");
        sample.write(path, "other");
        run(&sample, "reused");
    }
}

/// A file Git tracks in the lane under a built-in name: tracking says it is source, so the key
/// counts it by its content from the first run, and its read is no ignored read to warn of. The
/// built-in list still leaves out a file there that Git would add.
#[test]
fn a_listed_file_under_an_ignored_folder_name_in_the_lane_is_stamped() {
    let path = "web/vendor/a.js";
    let sample = ignored_input(path);
    let doc = run(&sample, "fresh");
    assert!(!warned(&doc, "FG2048", path), "{doc}");
    assert!(!warned(&doc, "FG2049", path), "{doc}");
    detects_restored_times(&sample, path);
}

/// The names of the targets a run with `--changed HEAD` chose, and why it had no work when it
/// chose none. A run with no changed path could check nothing, so it exits 3.
fn changed_targets(sample: &Sample) -> (Vec<String>, Value) {
    let out = sample
        .kept_command()
        .args(["run", "--json", "--changed", "HEAD"])
        .output()
        .unwrap();
    let (doc, exit) = document(&out);
    let targets = doc["targets"].as_array().unwrap().iter();
    let names: Vec<_> = targets
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(exit == 0 || exit == 3 && names.is_empty(), "{doc}");
    (names, doc["no_work"].clone())
}

/// Under `--changed`, an edit to a file Git tracks under a built-in name selects its lane's
/// target, as any source file does. A new file there that Git ignores is no change at all. A new
/// file under a built-in name that Git would add is a change the built-in list leaves out, so it
/// selects nothing and counts for nothing in the key.
#[test]
fn a_changed_tracked_file_under_an_ignored_folder_name_selects_its_lane() {
    let sample = project("web/input");
    sample.write(".gitignore", "/web/vendor/built/\n");
    sample.write("web/vendor/a.js", "first");
    commit(sample.dir.path(), "a tracked vendored file");
    assert!(changed_targets(&sample).0.is_empty());
    sample.write("web/vendor/built/x.js", "made");
    assert!(changed_targets(&sample).0.is_empty());
    run(&sample, "fresh");
    sample.write("web/node_modules/pkg/x.js", "loose");
    let (names, idle) = changed_targets(&sample);
    assert!(
        names.is_empty() && idle == "every_change_ignored",
        "{names:?} {idle}"
    );
    run(&sample, "reused");
    sample.write("web/vendor/a.js", "second");
    assert_eq!(changed_targets(&sample).0, ["ui"]);
    run(&sample, "reused");
}

/// A listed doc in the lane: the key leaves it out, so its read must add its content.
#[test]
fn a_listed_doc_in_the_lane_is_stamped() {
    stamps_and_detects_restored_times("web/README.md");
}

#[test]
fn ignored_open_during_a_rewrite_cannot_stamp_the_later_bytes() {
    let sample = project("web/input");
    let file = sample.dir.path().join("fastgate.toml");
    let config = std::fs::read_to_string(file).unwrap().replace(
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
    let config = std::fs::read_to_string(path)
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

#[test]
fn committed_converted_declarations_reuse_until_the_loaded_bytes_change() {
    use crate::common::git;
    for filter in ["text eol=crlf", "filter=declaration"] {
        let sample = project("web/input");
        let root = sample.dir.path();
        if filter.starts_with("filter") {
            git(
                root,
                &[
                    "config",
                    "filter.declaration.smudge",
                    "sed 's/# checked/# local/'",
                ],
            );
            git(
                root,
                &[
                    "config",
                    "filter.declaration.clean",
                    "sed 's/# local/# checked/'",
                ],
            );
        }
        sample.write(".gitattributes", &format!("fastgate.toml {filter}\n"));
        let path = root.join("fastgate.toml");
        let content = std::fs::read_to_string(&path).unwrap();
        sample.write("fastgate.toml", &format!("# checked\n{content}"));
        commit(root, "convert on checkout");
        std::fs::remove_file(&path).unwrap();
        git(root, &["checkout", "HEAD", "--", "fastgate.toml"]);
        let checked = std::fs::read_to_string(&path).unwrap();
        assert!(checked.contains("\r\n") || checked.contains("# local"));
        run(&sample, "fresh");
        run(&sample, "reused");
        sample.write("fastgate.toml", &format!("{checked}# changed\n"));
        git(root, &["add", "fastgate.toml"]);
        for _ in 0..2 {
            let report = run(&sample, "fresh");
            assert!(
                report["targets"][0]["cache"]["why"]
                    .as_str()
                    .unwrap()
                    .contains("commit"),
                "{report}"
            );
        }
    }
}

const OUTPUT: &str = "web/types/vendor/test.d.ts";

/// The project whose `ui` writes [`OUTPUT`] and reads it back, the same bytes on every run, with
/// `extra` added to its target table.
fn writes_then_reads(extra: &str) -> Sample {
    let sample = project("web/input");
    let file = sample.dir.path().join("fastgate.toml");
    let config = std::fs::read_to_string(file)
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
    let config = std::fs::read_to_string(file).unwrap();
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
/// on a later fresh run too, and the next run reuses it. The line puts the file in the key, so the
/// run after the one that made it starts again once.
#[test]
fn an_ignored_file_a_test_writes_over_with_the_same_bytes_keeps_a_declared_pass() {
    let sample = writes_then_reads(&format!("rewrites = [\"{OUTPUT}\"]\n"));
    assert!(stored(&run(&sample, "fresh")));
    assert!(stored(&run(&sample, "fresh")));
    run(&sample, "reused");
    sample.write("admin/input", "second");
    let doc = run(&sample, "fresh");
    assert!(stored(&doc), "{doc}");
    run(&sample, "reused");
}

/// The `front` boundary of [`project`], running `command`, that says it writes `rewrites` again.
fn rewriting(sample: &Sample, command: &str, rewrites: Option<&str>) {
    let file = sample.dir.path().join("fastgate.toml");
    let mut config = std::fs::read_to_string(file)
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
