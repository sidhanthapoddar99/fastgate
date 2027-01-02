//! A rustfmt unit that its last pass answers, and what takes that answer away. Only a check of the
//! whole unit keeps or takes a pass, so each one here is a full gate.

use super::{fs, git, project, report};
use crate::common::Sample;
use crate::common::kinds::kind;
use serde_json::Value;

#[test]
fn rustfmt_names_the_file_it_left_out_even_on_reuse() {
    let sample = project();
    sample.write("src/made/bad.rs", "// formatter-skip formatter-fault\n");
    let args = ["run"];
    for reused in [false, true] {
        let doc = report(&sample, &args, 0);
        let lint = &kind(&doc, "lint");
        let unit = super::unit(&lint["targets"], "app.format");
        assert_eq!(!unit["reused"].is_null(), reused, "{doc:#}");
        assert_eq!(unit["files"], 3, "{unit:#}");
        assert_eq!(unit["checked"], 2, "{unit:#}");
        assert_eq!(lint["waived_count"], 1);
        assert_eq!(
            lint["waived"],
            serde_json::json!([{"path": "src/made/bad.rs", "rule": "rustfmt"}])
        );
    }
    let out = sample.run_env(&args, &[crate::common::LIGHT_JOBS]);
    let text = crate::common::stdout(&out);
    let line = "lint · intentionally unchecked 1 (src/made/bad.rs via rustfmt)";
    assert!(text.contains(line), "{text}");
}

/// The format unit's row in a full gate, which ends with `exit`.
#[track_caller]
fn format(sample: &Sample, exit: i32) -> Value {
    let doc = report(sample, &["run"], exit);
    let lint = kind(&doc, "lint");
    let units = lint["targets"].as_array();
    let mut units = units.unwrap_or_else(|| panic!("{doc:#}")).iter();
    units
        .find(|unit| unit["name"] == "app.format")
        .unwrap()
        .clone()
}

/// A green gate, and one that the pass of the first answers.
#[track_caller]
fn settled(sample: &Sample, why: &str) {
    let first = format(sample, 0);
    assert!(first["reused"].is_null(), "{why}: {first:#}");
    let second = format(sample, 0);
    assert!(!second["reused"].is_null(), "{why}: {second:#}");
    assert_eq!(first["checked"], second["checked"], "{why}");
}

#[test]
fn an_unchanged_format_unit_is_answered_until_a_source_or_a_config_changes() {
    let sample = project();
    settled(&sample, "the first gate");
    sample.write("src/child.rs", "pub fn child() {}\n// formatter-fault\n");
    let unit = format(&sample, 1);
    assert_eq!(unit["status"], "failed", "{unit:#}");
    sample.write("src/child.rs", "pub fn child() {}\n// two\n");
    settled(&sample, "another source");
    let manifest = "[package]\nname = \"fixture\"\nversion = \"0.2.0\"\nedition = \"2024\"\n";
    sample.write("Cargo.toml", manifest);
    settled(&sample, "the manifest that gives the edition");
    sample.write("rustfmt.toml", "max_width = 90\n");
    settled(&sample, "a new config");
    sample.write("rustfmt.toml", "max_width = 80\n");
    settled(&sample, "an edited config");
    // rustfmt also takes the config of the person, which no file of the checkout names.
    let own = sample.home.path().join(".config/rustfmt");
    fs::create_dir_all(&own).unwrap();
    fs::remove_file(sample.dir.path().join("rustfmt.toml")).unwrap();
    let unit = format(&sample, 0);
    assert!(!unit["reused"].is_null(), "the pass of before: {unit:#}");
    fs::write(own.join("rustfmt.toml"), "max_width = 70\n").unwrap();
    settled(&sample, "the person's own config");
}

#[test]
fn an_edit_that_rustfmt_never_reads_keeps_the_pass() {
    let sample = project();
    sample.write("notes.txt", "one\n");
    settled(&sample, "the first gate");
    sample.write("notes.txt", "two\n");
    let unit = format(&sample, 0);
    assert!(!unit["reused"].is_null(), "{unit:#}");
}

/// The key cannot hold `.git/format-fails`. The red check here looks at the changed files alone.
#[test]
fn a_finding_in_the_changed_files_takes_the_pass_of_the_whole_unit() {
    let sample = project();
    sample.write("src/child.rs", "pub fn child() {}\n// changed\n");
    settled(&sample, "the first gate");
    fs::write(sample.dir.path().join(".git/format-fails"), "").unwrap();
    let doc = report(&sample, &["run", "app.format", "--delta", "HEAD"], 1);
    assert_eq!(doc["targets"][0]["status"], "failed", "{doc:#}");
    let unit = format(&sample, 1);
    assert_eq!(unit["status"], "failed", "{unit:#}");
}

#[test]
fn a_silent_rustfmt_has_no_coverage_and_keeps_its_pass() {
    let sample = project();
    let args = ["run"];
    let silent = ("FG_FIXTURE_RUSTFMT_SILENT", "1");
    for reused in [false, true] {
        let doc = super::report_with_env(&sample, &args, 0, &[silent]);
        let lint = &kind(&doc, "lint");
        let unit = super::unit(&lint["targets"], "app.format");
        assert_eq!(!unit["reused"].is_null(), reused, "{doc:#}");
        assert_eq!(unit["files"], 2);
        assert_eq!(unit["checked"], 0);
        assert_eq!(unit["unknown"], 2);
        assert!(lint["waived"].is_null(), "{doc:#}");
    }
    let out = sample.run_env(&args, &[crate::common::LIGHT_JOBS, silent]);
    let text = crate::common::stdout(&out);
    assert!(
        text.contains("2 files, rustfmt didn't say which it read"),
        "{text}"
    );
}

#[test]
fn a_new_edited_or_removed_rustfmt_config_can_reveal_a_fault() {
    for config in ["rustfmt.toml", "src/made/rustfmt.toml"] {
        let sample = project();
        let source = "src/made/bad.rs";
        let disabled = "disable_all_formatting = true\n";
        let narrow = "max_width = 20\n";
        sample.write(source, "// wide-line\n");
        assert_eq!(format(&sample, 0)["checked"], 3);
        sample.write(config, narrow);
        assert_eq!(format(&sample, 1)["findings"][0]["file"], source);

        sample.write(source, "// formatter-fault\n");
        sample.write(config, disabled);
        let left = if config == "rustfmt.toml" { 0 } else { 2 };
        assert_eq!(format(&sample, 0)["checked"], left);
        sample.write(config, narrow);
        assert_eq!(format(&sample, 1)["findings"][0]["file"], source);

        sample.write(config, disabled);
        assert_eq!(format(&sample, 0)["checked"], left);
        assert!(!format(&sample, 0)["reused"].is_null(), "{config}");
        fs::remove_file(sample.dir.path().join(config)).unwrap();
        assert_eq!(format(&sample, 1)["findings"][0]["file"], source);
    }
}

/// rustfmt gets every file of the workspace, also one that the boundary does not name or that Git
/// lists although a rule ignores it. Its own text decides whether rustfmt leaves it out.
#[test]
fn a_file_that_skipped_itself_is_checked_once_its_text_changes() {
    for (source, ignored) in [
        ("src/made/bad.rs", ""),
        ("tools/outside.rs", ""),
        ("made/listed.rs", "/made/\n"),
    ] {
        let sample = project();
        sample.write(".gitignore", ignored);
        sample.write(source, "// formatter-skip formatter-fault\n");
        let root = sample.dir.path();
        git(root, &["add", "-f", "."]);
        git(root, &["commit", "-qm", "a file that skips itself"]);
        assert_eq!(format(&sample, 0)["checked"], 2, "{source}");
        format(&sample, 0);
        sample.write(source, "// formatter-fault\n");
        let unit = format(&sample, 1);
        assert_eq!(unit["findings"][0]["file"], source, "{unit:#}");
    }
}

#[test]
fn a_file_clippy_read_and_a_format_exception_are_absent_from_waivers() {
    let sample = project();
    let except = "format: { except: ['src/made/**'] }\n";
    super::set_app(&sample, &super::app(&[super::TYPES, except, super::UNIT]));
    sample.write("src/child.rs", "// formatter-skip\n");
    sample.write("src/made/bad.rs", "// formatter-fault\n");
    let doc = report(&sample, &["run"], 0);
    let lint = &kind(&doc, "lint");
    let unit = super::unit(&lint["targets"], "app.format");
    assert_eq!(unit["files"], 2);
    assert_eq!(unit["checked"], 1);
    assert!(lint["waived"].is_null(), "{lint:#}");
}

#[test]
fn lint_counts_only_the_changed_files_rustfmt_read() {
    let sample = project();
    sample.write("src/with space.rs", "// formatter-skip\n");
    sample.write("src/another.rs", "// checked\n");
    sample.write("src/child.rs", "// changed\n");
    let args = ["run", "app.format", "--delta", "HEAD"];
    let doc = report(&sample, &args, 0);
    let lint = kind(&doc, "lint");
    assert_eq!(lint["targets"][0]["files"], 3);
    assert_eq!(lint["targets"][0]["checked"], 2);
    assert_eq!(lint["waived_count"], 1);
    assert_eq!(lint["waived"][0]["path"], "src/with space.rs");
    let out = sample.run_env(&args, &[crate::common::LIGHT_JOBS]);
    let text = crate::common::stdout(&out);
    assert!(text.contains("src/with space.rs via rustfmt"), "{text}");
}
