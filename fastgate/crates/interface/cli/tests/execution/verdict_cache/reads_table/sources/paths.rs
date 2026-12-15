//! The paths that a doctest target's sources give their file macros. A plain path counts wherever
//! it leads, inside the package too, and so does one from the package's folder. A fixed file the
//! build script writes below `OUT_DIR` keeps the pass, and any other path a macro makes, or a file
//! macro in doc text past a comment, keeps no pass.

use super::{
    BROKEN_GUIDE, FALSE, GUIDE, append, doctested, fails_once_changed, keeps_no_pass, kept,
    package, ran, write,
};
use crate::common::Sample;

#[test]
fn a_guide_inside_its_package_that_git_ignores_counts_by_content() {
    // Git ignores it, and fastgate would drop it as a log.
    let sample = doctested(|dir| {
        append(dir, ".gitignore", "/crates/a/guide.log\n");
        write(dir, "crates/a/guide.log", GUIDE);
        let top = "#![cfg_attr(doctest, doc = include_str!(\"../guide.log\"))]";
        package(dir, "a", top, "");
    });
    fails_once_changed(&sample, ("crates/a/guide.log", BROKEN_GUIDE.1), FALSE);
}

#[test]
fn a_guide_named_from_the_package_s_folder_counts_by_content() {
    // The same with `include-ignored`, which counts it whatever the scan finds.
    for declared in ["", "include-ignored = ['docs/guide.md']\n"] {
        let sample = doctested(|dir| {
            let config = format!("[target.rust]\nrunner = 'rust'\nbudget = '30s'\n{declared}");
            write(dir, "fastgate.toml", &config);
            append(dir, ".gitignore", "/docs/guide.md\n");
            write(dir, "docs/guide.md", GUIDE);
            let path = "concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../docs/guide.md\")";
            let top = format!("#![cfg_attr(doctest, doc = include_str!({path}))]");
            package(dir, "a", &top, "");
        });
        fails_once_changed(&sample, BROKEN_GUIDE, FALSE);
    }
}

#[test]
fn a_guide_named_by_a_path_a_macro_makes_otherwise_keeps_no_pass() {
    let tops = [
        "#![cfg_attr(doctest, doc = include_str!(concat!(\"../../../docs/\", env!(\"CARGO_PKG_NAME\"), \".md\")))]",
        "#[cfg(doctest)]\nmacro_rules! guided { ($name:literal) => {\n    \
         #[doc = include_str!(concat!(\"../../../docs/\", $name))] pub fn guided() {}\n}; }\n\
         #[cfg(doctest)]\nguided!(\"a.md\");",
    ];
    for top in tops {
        let sample = doctested(|dir| {
            append(dir, ".gitignore", "/docs/a.md\n");
            write(dir, "docs/a.md", GUIDE);
            package(dir, "a", top, "");
        });
        keeps_no_pass(&sample, ("docs/a.md", BROKEN_GUIDE.1), FALSE);
    }
}

#[test]
fn a_file_macro_past_a_comment_in_doc_text_keeps_no_pass() {
    for call in [
        "include /* source */ !(\"../../../docs/example.rs\");",
        "include // source\n/// !(\"../../../docs/example.rs\");",
    ] {
        let sample = doctested(|dir| {
            append(dir, ".gitignore", "/docs/example.rs\n");
            write(dir, "docs/example.rs", "\"ok\"\n");
            let block = format!(
                "/// ```\n/// let v: &str = {call}\n/// assert_eq!(v.trim(), \"ok\");\n/// ```\npub fn shared() {{}}"
            );
            package(dir, "a", &block, "");
        });
        keeps_no_pass(&sample, ("docs/example.rs", "\"bad\"\n"), "left: \"bad\"");
    }
}

/// Package `a`'s build script writes `gen.rs` in `OUT_DIR`, which its library brings in at `path`.
fn built(path: &str) -> Sample {
    doctested(|dir| {
        let script = "fn main() {\n    let out = std::env::var(\"OUT_DIR\").unwrap();\n    \
                      std::fs::write(format!(\"{out}/gen.rs\"), \"pub fn made() {}\\n\").unwrap();\n    \
                      println!(\"cargo:rerun-if-changed=build.rs\");\n}\n";
        write(dir, "crates/a/build.rs", script);
        let top = format!("include!(concat!(env!(\"OUT_DIR\"), \"{path}\"));");
        package(dir, "a", &top, "");
    })
}

#[test]
fn a_file_the_build_script_writes_below_out_dir_keeps_the_pass() {
    let sample = built("/gen.rs");
    ran(&sample);
    kept(&sample);
}

#[test]
fn a_file_above_out_dir_keeps_no_pass() {
    // This one leads back to the same file, but a path that climbs out of `OUT_DIR` can lead to
    // any file.
    let sample = built("/../out/gen.rs");
    ran(&sample);
    ran(&sample);
}
