use super::{Read, in_text, reads};

fn doctest(path: &str) -> Read {
    Read::Doctest(path.into())
}

#[test]
fn a_doc_block_that_includes_a_file_reads_its_path() {
    let source = r#"
/// ```
/// let text = include_str!("../../docs/example.txt");
/// let bytes = std::include_bytes!(r"data.bin");
/// let both = include!["gen.rs"];
/// ```
pub fn f() {}

//! ```
//! include_str!("../top.md");
//! ```
"#;
    assert_eq!(
        reads(source).expect("lexes"),
        [
            doctest("../../docs/example.txt"),
            doctest("data.bin"),
            doctest("gen.rs"),
            doctest("../top.md"),
        ]
    );
}

#[test]
fn code_and_plain_comments_read_nothing_here() {
    // rustc records what code includes, and a plain comment is no doc block.
    let source = "// include_str!(\"x\")\nconst X: &str = include_str!(\"y\");\n/// `include_str!` reads a file.\npub fn f() {}\n";
    assert_eq!(reads(source).expect("lexes"), []);
}

#[test]
fn a_path_that_is_no_plain_string_is_unknown() {
    let cases = [
        "include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/x\"))",
        "include_str!(\"a\\nb\")",
        "include_str!(",
        "include_str!",
        "include_str",
    ];
    for text in cases {
        assert_eq!(in_text(text), [Read::Unknown], "{text}");
    }
    assert_eq!(in_text("features include"), []);
    assert_eq!(in_text("my_include_str!(\"x\")"), []);
}

#[test]
fn a_doc_attribute_that_includes_a_file_makes_docs_of_it() {
    let source = r#"
#![doc = include_str!("../README.md")]
#![cfg_attr(doc, doc = include_str!("../../GUIDE.md"))]
#[doc = include_str!(concat!("../", "x.md"))]
#[doc = "```\ninclude_str!(\"y\");\n```"]
#[doc = "plain words"]
pub fn f() {}
"#;
    assert_eq!(
        reads(source).expect("lexes"),
        [
            Read::Docs("../README.md".into()),
            Read::Docs("../../GUIDE.md".into()),
            Read::Unknown,
            Read::Unknown,
        ]
    );
}

#[test]
fn a_module_placed_above_its_folder_is_unknown() {
    let source = r#"
#[path = "inner/m.rs"]
mod inside;
#[path = "../../shared/m.rs"]
mod above;
#[cfg_attr(unix, path = "/abs/m.rs")]
mod absolute;
fn f() { let path = "../x"; }
"#;
    assert_eq!(
        reads(source).expect("lexes"),
        [Read::Unknown, Read::Unknown]
    );
}
