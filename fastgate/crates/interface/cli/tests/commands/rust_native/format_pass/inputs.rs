//! A full format check reads selected sources, their settings and the programs it starts.

use super::{format, fs, git, project, reused, settled};
use crate::common::Sample;

#[track_caller]
fn still_green(sample: &Sample) {
    let unit = format(sample, 0);
    assert!(reused(&unit), "{unit:#}");
}

#[test]
fn new_ignored_names_outside_the_format_inputs_keep_the_pass() {
    let sample = project();
    sample.write(".gitignore", "build/\ntarget/\n");
    sample.write("build/out.bin", "before\n");
    crate::common::commit(sample.dir.path(), "ignore build outputs");
    settled(&sample, "before the build");
    for path in [
        "build/new.bin",
        "build/copy/AGENTS.md",
        "build/out.bin",
        "target/extra.bin",
    ] {
        sample.write(path, "after\n");
        still_green(&sample);
    }
}

#[test]
fn committing_unrelated_text_keeps_the_format_pass() {
    let sample = project();
    sample.write("NOTES.md", "before\n");
    crate::common::commit(sample.dir.path(), "a note");
    settled(&sample, "before the edit");
    for path in ["NOTES.md", "OTHER.txt", "elsewhere/rustfmt.toml"] {
        sample.write(path, "# after\n");
        crate::common::commit(sample.dir.path(), path);
        still_green(&sample);
    }
}

#[test]
fn adding_a_source_or_changing_the_operand_list_ends_the_format_pass() {
    let sample = project();
    settled(&sample, "the original sources");
    sample.write("src/added.rs", "// formatter-fault\n");
    assert_eq!(format(&sample, 1)["findings"][0]["file"], "src/added.rs");
    sample.write("src/added.rs", "// fixed\n");
    settled(&sample, "the new source");
    let root = sample.dir.path();
    fs::rename(root.join("src/added.rs"), root.join("src/renamed.rs")).unwrap();
    settled(&sample, "the same bytes at another name");
    fs::remove_file(root.join("src/renamed.rs")).unwrap();
    assert_eq!(format(&sample, 0)["checked"], 2);
}

#[test]
fn a_new_nearer_ignored_config_can_make_a_green_source_fail() {
    let sample = project();
    sample.write(".gitignore", "src/rustfmt.toml\n");
    sample.write("src/child.rs", "// wide-line\n");
    sample.write("rustfmt.toml", "max_width = 80\n");
    settled(&sample, "the parent's config");
    sample.write("src/rustfmt.toml", "max_width = 20\n");
    assert_eq!(format(&sample, 1)["findings"][0]["file"], "src/child.rs");
}

#[test]
fn the_edition_toolchain_and_formatter_program_still_count() {
    let sample = project();
    settled(&sample, "edition 2024");
    sample.write(
        "Cargo.toml",
        "[package]\nname = \"fixture\"\nedition = \"2021\"\n",
    );
    settled(&sample, "the manifest chooses another edition");
    sample.write(
        "rust-toolchain.toml",
        "[toolchain]\nchannel = \"1.100.1-test-fixture\"\nprofile = \"minimal\"\n",
    );
    settled(&sample, "the toolchain settings");
    let fmt = sample
        .home
        .path()
        .join(".rustup/toolchains/1.100.1-test-fixture/bin/rustfmt");
    let tool = fs::read_to_string(&fmt).unwrap();
    fs::write(fmt, format!("{tool}\n# another executable\n")).unwrap();
    settled(&sample, "the formatter itself changed");
}

#[test]
fn a_tracked_source_link_still_counts_the_bytes_of_its_ignored_target() {
    let sample = project();
    sample.write(".gitignore", "build/\n");
    sample.write("build/linked.txt", "// clean\n");
    let root = sample.dir.path();
    std::os::unix::fs::symlink("../build/linked.txt", root.join("src/linked.rs")).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "a linked operand"]);
    settled(&sample, "a linked operand");
    // rustfmt can resolve the operand before looking for its config.
    sample.write("build/rustfmt.toml", "hard_tabs = true\n");
    settled(&sample, "a new config beside the link destination");
    sample.write("build/rustfmt.toml", "hard_tabs = false\n");
    settled(&sample, "an edited config beside the link destination");
    sample.write("build/linked.txt", "// formatter-fault\n");
    assert_eq!(format(&sample, 1)["findings"][0]["file"], "src/linked.rs");
}

#[test]
fn a_module_and_an_include_outside_the_operands_never_reach_rustfmt() {
    let sample = project();
    sample.write(".gitignore", "/generated/\n");
    sample.write(
        "src/lib.rs",
        "#[path = \"../generated/part.rs\"]\nmod part;\ninclude!(\"../generated/items.rs\");\n",
    );
    let check = || {
        let doc = super::report(&sample, &["run", "app.format"], 0);
        super::super::unit(&doc["targets"], "app.format").clone()
    };
    assert!(!reused(&check()));
    for path in ["generated/part.rs", "generated/items.rs"] {
        sample.write(path, "// formatter-fault\n");
        let unit = check();
        assert!(reused(&unit), "{unit:#}");
        assert_eq!(unit["checked"], 2);
    }
}

/// The formatter takes a suffix, including a file whose entire name is that suffix.
#[test]
fn a_source_named_dot_rs_cannot_hide_behind_a_pass() {
    let sample = project();
    settled(&sample, "before the new operand");
    sample.write("src/.rs", "// formatter-fault\n");
    assert_eq!(format(&sample, 1)["findings"][0]["file"], "src/.rs");
}
