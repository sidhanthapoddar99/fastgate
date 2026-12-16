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

#[test]
fn boundary_veto_names_an_outside_open_and_stores_nothing() {
    for file in ["api/input", "unowned.rs"] {
        let sample = project(file);
        for _ in 0..2 {
            let doc = run(&sample, "fresh");
            assert!(
                doc["diagnostics"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|d| d["code"] == "FG2048" && d["cause"].as_str().unwrap().contains(file)),
                "{doc}"
            );
        }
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

#[test]
fn boundary_veto_warns_once_for_large_ignored_trees_and_keeps_the_pass() {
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
        assert_eq!(warnings.len(), 1, "{doc}");
        let message = warnings[0]["cause"].as_str().unwrap();
        assert!(
            message.contains("web/") && message.contains("include"),
            "{message}"
        );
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

#[test]
fn private_records_are_neither_inputs_nor_observed_reads() {
    let sample = project("web/dist/.fastgate-build-once/record");
    sample.write(".gitignore", "/web/dist/\n");
    commit(sample.dir.path(), "an ignored output tree");
    let files = [
        "web/dist/.fastgate-build-once/record",
        "web/custom/.fastgate-held/lock",
        "web/.fastgate-build-guard/unit",
    ];
    for path in files {
        sample.write(path, "first");
    }
    run(&sample, "fresh");
    for path in files {
        sample.write(path, "second");
    }
    run(&sample, "reused");
    sample.write("web/.fastgate-settings/helper", "project input");
    run(&sample, "fresh");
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
    for _ in 0..2 {
        let report = run();
        let why = report["targets"][0]["cache"]["why"]
            .as_str()
            .unwrap_or_default();
        assert!(why.contains("beta/src/lib.rs"), "{report}");
    }
}

#[test]
fn a_listed_folder_link_outside_the_boundary_cannot_keep_a_pass() {
    let sample = project("web/linked/input");
    std::os::unix::fs::symlink("../api", sample.dir.path().join("web/linked")).unwrap();
    commit(sample.dir.path(), "link to a different lane");
    for _ in 0..2 {
        let report = run(&sample, "fresh");
        let why = report["targets"][0]["cache"]["why"].as_str().unwrap();
        assert!(why.contains("web/linked"), "{report}");
    }
}

#[test]
fn ignored_open_stamps_only_the_observed_paths_and_detects_restored_times() {
    for path in [
        "web/README.md",
        "notes.md",
        "web/vendor/a.js",
        "api/unlisted/input",
        "web/dist/nested/file",
    ] {
        let sample = project(path);
        sample.write(".gitignore", "/api/unlisted/\n/web/dist/\n");
        sample.write(path, "first");
        commit(sample.dir.path(), "ignored input");
        let doc = run(&sample, "fresh");
        assert!(
            doc["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == "FG2048" && d["cause"].as_str().unwrap().contains(path)),
            "{doc}"
        );
        run(&sample, "reused");
        sample.write("web/vendor/unread.js", "unread");
        run(&sample, "reused");
        let file = sample.dir.path().join(path);
        let mtime = file.metadata().unwrap().modified().unwrap();
        sample.write(path, "other");
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        run(&sample, "fresh");
        run(&sample, "reused");
        std::fs::remove_file(file).unwrap();
        let output = sample
            .kept_command()
            .args(["run", "--json", "--cache", "ui"])
            .output()
            .unwrap();
        let (report, exit) = document(&output);
        assert_eq!(exit, 1, "{report}");
    }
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

#[test]
fn ignored_output_written_before_the_first_read_is_stamped() {
    let sample = project("web/input");
    let file = sample.dir.path().join("fastgate.toml");
    let config = std::fs::read_to_string(file).unwrap().replace(
        r#"["cat", "web/input"]"#,
        r#"["sh", "-ec", "cat web/input > web/types/vendor/test.d.ts && cat web/types/vendor/test.d.ts"]"#,
    );
    sample.write("fastgate.toml", &config);
    sample.write(".gitignore", "/web/types/\n");
    sample.write("web/types/vendor/test.d.ts", "initial");
    commit(
        sample.dir.path(),
        "write generated declarations before reading them",
    );
    run(&sample, "fresh");
    run(&sample, "reused");
    sample.write("web/types/vendor/test.d.ts", "changed outside the test");
    run(&sample, "fresh");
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
