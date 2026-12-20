use super::*;
use crate::clippy::dependencies::platform::{Cfg, Target};
use std::fs;

const LIB: &str = r#"#![allow(dead_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![doc = include_str!("../README.md")]
//! The crate.

/// Flat file, with children in `flat/`.
#[macro_use]
mod flat;
pub(crate) mod nested;
mod r#type;
#[rustfmt::skip]
#[path = "other/place.rs"]
#[path = "ignored.rs"]
mod moved;
mod inline {
    mod inside;
    #[path = "beside.rs"]
    mod pathed;
}
mod gated_inline {
    #![cfg(feature = "unknown")]
    mod unproved;
}
mod enabled_inline {
    #![cfg(all(feature = "on" /* enabled for this artifact */, true))]
    mod proved;
}
#[path = "folder"]
mod renamed {
    mod leaf;
}
#[cfg(feature = "on")]
mod featured;
#[cfg(all(feature = "on", any(feature = "unknown", true), not(false)))]
mod logic;
#[cfg_attr(feature = "on", path = "swapped.rs")]
mod swap;
#[cfg_attr(feature = "unknown", allow(unused))]
mod lint_only;
#[cfg(feature = "unknown")]
mod unfeatured;
#[cfg(test)]
mod tests;
#[cfg(not(feature = "on"))]
mod excluded;
#[cfg(any(feature = "unknown", false))]
mod undecided;
#[cfg_attr(docsrs, path = "maybe.rs")]
mod maybe;
#[custom::rewrite]
mod custom;
mod gated;
mod broken;
mod ghost;
mod twice;
macro_rules! declare { () => { mod hidden; }; }
pub const TEXT: &str = include_str!("embedded.rs");
fn block() {
    #[path = "blocky.rs"]
    mod blocky;
}
"#;

/// Every file of the fixture, and whether rustc's dep-info names it.
const FILES: &[(&str, &str, bool)] = &[
    ("src/flat.rs", "mod deep;\nmod inner { mod x; }\n", true),
    ("src/flat/deep.rs", "", true),
    ("src/flat/inner/x.rs", "", true),
    ("src/nested/mod.rs", "mod leaf;\n", true),
    ("src/nested/leaf.rs", "", true),
    ("src/type.rs", "", true),
    ("src/other/place.rs", "mod sibling;\n", true),
    ("src/other/sibling.rs", "", true),
    ("src/inline/inside.rs", "", true),
    ("src/inline/beside.rs", "", true),
    ("src/gated_inline/unproved.rs", "", true),
    ("src/enabled_inline/proved.rs", "", true),
    ("src/folder/leaf.rs", "", true),
    ("src/featured.rs", "", true),
    ("src/logic.rs", "", true),
    ("src/swapped.rs", "", true),
    ("src/lint_only.rs", "", true),
    ("src/unfeatured.rs", "", true),
    ("src/tests.rs", "", true),
    ("src/excluded.rs", "", true),
    ("src/undecided.rs", "", true),
    ("src/maybe.rs", "", true),
    ("src/custom.rs", "", true),
    (
        "src/gated.rs",
        "#![cfg(feature = \"unknown\")]\nmod below;\n",
        true,
    ),
    ("src/gated/below.rs", "", true),
    ("src/broken.rs", "fn broken( {\nmod below;\n", true),
    ("src/broken/below.rs", "", true),
    ("src/ghost.rs", "", false),
    ("src/twice.rs", "", true),
    ("src/twice/mod.rs", "", true),
    ("src/hidden.rs", "", true),
    ("src/embedded.rs", "fn text() {}\n", true),
    ("src/blocky.rs", "", true),
];

const CREDITED: &[&str] = &[
    "src/enabled_inline/proved.rs",
    "src/featured.rs",
    "src/flat.rs",
    "src/flat/deep.rs",
    "src/flat/inner/x.rs",
    "src/folder/leaf.rs",
    "src/inline/beside.rs",
    "src/inline/inside.rs",
    "src/lib.rs",
    "src/lint_only.rs",
    "src/logic.rs",
    "src/nested/leaf.rs",
    "src/nested/mod.rs",
    "src/other/place.rs",
    "src/other/sibling.rs",
    "src/swapped.rs",
    "src/type.rs",
];

fn crate_tree(lib: &str, files: &[(&str, &str, bool)]) -> (tempfile::TempDir, BTreeSet<PathBuf>) {
    let dir = tempfile::tempdir().unwrap();
    let root = fastgate_base::path::canonical(dir.path()).unwrap();
    let mut loaded = BTreeSet::from([root.join("src/lib.rs")]);
    for (path, text, read) in [("src/lib.rs", lib, true)].iter().chain(files) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        if *read {
            loaded.insert(path);
        }
    }
    (dir, loaded)
}

fn walk(dir: &tempfile::TempDir, loaded: &BTreeSet<PathBuf>, test: bool) -> Vec<String> {
    walk_for(dir, loaded, test, None)
}

fn walk_for(
    dir: &tempfile::TempDir,
    loaded: &BTreeSet<PathBuf>,
    test: bool,
    target: Option<&Target>,
) -> Vec<String> {
    let root = fastgate_base::path::canonical(dir.path()).unwrap();
    let features = BTreeSet::from(["on".to_owned()]);
    let facts = Facts {
        features: &features,
        test,
        target,
        absent_is_unset: true,
    };
    let crate_root = root.join("src/lib.rs");
    let mut credited: Vec<_> = checked(&root, &crate_root, loaded, &facts, &mut Sources::default())
        .iter()
        .map(|path| fastgate_diag::findings::finding::slashed(path))
        .collect();
    credited.sort();
    credited
}

#[test]
fn only_files_reached_as_modules_earn_credit() {
    let (dir, loaded) = crate_tree(LIB, FILES);
    assert_eq!(walk(&dir, &loaded, false), CREDITED);
    // A test build sets `cfg(test)`, so its test module compiles.
    let mut tested = CREDITED.to_vec();
    tested.push("src/tests.rs");
    tested.sort();
    assert_eq!(walk(&dir, &loaded, true), tested);
}

#[test]
fn a_crate_root_that_may_not_compile_credits_nothing() {
    for inner in ["#![cfg(test)]", "#![custom_inner]", "#![path = \"x.rs\"]"] {
        let (dir, loaded) = crate_tree(&format!("{inner}\nmod flat;\n"), &FILES[..1]);
        assert!(walk(&dir, &loaded, false).is_empty(), "{inner}");
    }
}

#[cfg(unix)]
#[test]
fn a_linked_module_file_earns_no_credit() {
    let (dir, loaded) = crate_tree("mod alias;\nmod real;\n", &[("src/real.rs", "", true)]);
    let root = fastgate_base::path::canonical(dir.path()).unwrap();
    std::os::unix::fs::symlink(root.join("src/real.rs"), root.join("src/alias.rs")).unwrap();
    let mut loaded = loaded;
    loaded.insert(root.join("src/alias.rs"));
    assert_eq!(walk(&dir, &loaded, false), ["src/lib.rs", "src/real.rs"]);
}

#[test]
fn artifacts_of_one_read_parse_each_module_file_once() {
    let (dir, loaded) = crate_tree(LIB, FILES);
    let root = fastgate_base::path::canonical(dir.path()).unwrap();
    let features = BTreeSet::from(["on".to_owned()]);
    let facts = |test| Facts {
        features: &features,
        test,
        target: None,
        absent_is_unset: true,
    };
    let crate_root = root.join("src/lib.rs");
    let before = parses();
    let mut sources = Sources::default();
    let library = checked(&root, &crate_root, &loaded, &facts(false), &mut sources);
    let once = parses() - before;
    let tested = checked(&root, &crate_root, &loaded, &facts(true), &mut sources);
    // The test build reaches one more file, `src/tests.rs`; every other file is parsed already.
    assert_eq!(parses() - before, once + 1);
    let alone = |test| {
        checked(
            &root,
            &crate_root,
            &loaded,
            &facts(test),
            &mut Sources::default(),
        )
    };
    assert_eq!(library, alone(false));
    assert_eq!(tested, alone(true));
}

fn cfg(set: &[(&str, Option<&str>)]) -> Cfg {
    let set = set
        .iter()
        .map(|(name, value)| ((*name).to_owned(), value.map(str::to_owned)));
    set.collect()
}

/// rustc loads a module behind `cfg(target_os = ...)` only for that target, so the build's own
/// target proves it loads; a name flags may set, such as `target_feature`, proves nothing.
#[test]
fn a_module_the_target_gates_earns_credit_on_that_target_alone() {
    let lib = "#[cfg(target_os = \"linux\")]\nmod linux;\n#[cfg(not(unix))]\nmod elsewhere;\n\
               #[cfg(target_feature = \"sse2\")]\nmod featured;\n";
    let files = [
        ("src/linux.rs", "", true),
        ("src/elsewhere.rs", "", true),
        ("src/featured.rs", "", true),
    ];
    let (dir, loaded) = crate_tree(lib, &files);
    let linux = Target::known(cfg(&[
        ("target_os", Some("linux")),
        ("unix", None),
        ("target_feature", Some("sse2")),
    ]));
    let linux = walk_for(&dir, &loaded, false, Some(&linux));
    assert_eq!(linux, ["src/lib.rs", "src/linux.rs"]);
    let windows = Target::known(cfg(&[("target_os", Some("windows")), ("windows", None)]));
    let windows = walk_for(&dir, &loaded, false, Some(&windows));
    assert_eq!(windows, ["src/elsewhere.rs", "src/lib.rs"]);
    assert_eq!(
        walk(&dir, &loaded, false),
        ["src/lib.rs"],
        "no known target proves nothing"
    );
}
