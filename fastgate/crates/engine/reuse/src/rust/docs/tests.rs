use super::{Read, in_text, modules, reads};

fn doctest(path: &str) -> Read {
    Read::Doctest(path.into())
}

fn unknown(source: &str) -> bool {
    let found = reads(source).expect("lexes");
    found.iter().any(|read| matches!(read, Read::Unknown(_)))
}

#[test]
fn a_doc_block_that_includes_a_file_reads_its_path() {
    let source = r#"
/// ```
/// let text = include_str!("../../docs/example.txt");
/// let bytes = std::include_bytes!(r"data.bin");
/// let more = include_str!["more.txt",];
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
            doctest("more.txt"),
            doctest("../top.md"),
        ]
    );
}

#[test]
fn plain_comments_and_prose_read_nothing() {
    // rustc records what `include_str!` in code reads, and a plain comment is no doc block.
    let source = "// include_str!(\"x\")\nconst X: &str = include_str!(\"y\");\n/// `include_str!` reads a file.\npub fn f() {}\n";
    assert_eq!(reads(source).expect("lexes"), []);
    assert_eq!(in_text("features include"), []);
    assert_eq!(in_text("my_include_str!(\"x\")"), []);
}

#[test]
fn a_call_whose_path_is_no_plain_string_is_unknown() {
    let cases = [
        "include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/x\"))",
        "include_str!(\"a\\nb\")",
        "include_str!(",
        "include_str!",
        "include_str",
        "include!(\"gen.rs\")",
    ];
    for text in cases {
        let found = in_text(text);
        assert!(matches!(found[..], [Read::Unknown(_)]), "{text}: {found:?}");
    }
}

#[test]
fn an_include_in_code_is_unknown() {
    // What it brings in may hold doc blocks of its own, and no scan here reads it.
    for source in [
        "include!(\"../shared/gen.rs\");\n",
        "std::include!(\"gen.rs\");\n",
        "fn f() { include!(concat!(env!(\"OUT_DIR\"), \"/gen.rs\")); }\n",
    ] {
        assert!(unknown(source), "{source}");
    }
}

#[test]
fn a_doc_attribute_reads_only_a_plain_string_or_a_plain_include() {
    let source = r#"
#![doc = include_str!("../README.md")]
#![cfg_attr(doc, doc = include_str!("../../GUIDE.md"))]
#[doc = "plain words"]
pub fn f() {}
"#;
    assert_eq!(
        reads(source).expect("lexes"),
        [
            Read::Docs("../README.md".into()),
            Read::Docs("../../GUIDE.md".into()),
        ]
    );
    let unknowns = [
        "#[doc = include_str!(concat!(\"../\", \"x.md\"))]\npub fn f() {}\n",
        "#[doc = \"```\\ninclude_str!(\\\"y\\\");\\n```\"]\npub fn f() {}\n",
        "#![cfg_attr(doc, doc = core::include_str!(\"../x.md\"))]\n",
        "#![doc = ::std::include_str!(\"../x.md\")]\n",
        "#![doc = include_str!(\"../x.md\") ]\n#![doc = include_bytes!(\"x\")]\n",
        "macro_rules! m { ($d:expr) => { #[doc = $d] pub fn f() {} }; }\n",
        "#[doc = concat!(\"a\", \"b\")]\npub fn f() {}\n",
    ];
    for source in unknowns.iter().skip(1) {
        assert!(unknown(source), "{source}");
    }
    assert!(unknown(unknowns[0]));
}

#[test]
fn a_word_named_doc_or_path_outside_an_attribute_reads_nothing() {
    let source = "fn f(doc: &str, path: &str) { let doc = 1; let path = \"../x\"; }\n";
    assert_eq!(reads(source).expect("lexes"), []);
}

#[test]
fn a_module_is_placed_only_at_a_rust_file_below_its_folder_at_the_top_of_the_file() {
    let source = "#[path = \"inner/m.rs\"]\nmod inside;\n";
    assert_eq!(
        reads(source).expect("lexes"),
        [Read::Module("inner/m.rs".into())]
    );
    for source in [
        "#[path = \"../../shared/m.rs\"]\nmod above;\n",
        "#[cfg_attr(unix, path = \"/abs/m.rs\")]\nmod absolute;\n",
        "#[path = \"extra.inc\"]\nmod other;\n",
        "#[path = \"inner//m.rs\"]\nmod doubled;\n",
        "mod outer { #[path = \"m.rs\"] mod inner; }\n",
    ] {
        assert!(unknown(source), "{source}");
    }
}

#[test]
fn a_plain_comment_inside_an_attribute_or_a_call_hides_nothing() {
    let source = "#![\n    // the guide\n    doc = include_str!(\"../guide.md\")\n]\n";
    assert_eq!(
        reads(source).expect("lexes"),
        [Read::Docs("../guide.md".into())]
    );
    for source in [
        "#[cfg_attr(unix, // shared\n path = \"../../shared/m.rs\")]\nmod m;\n",
        "include /* made */ !(\"../shared/gen.rs\");\n",
        "#![cfg_attr(doc, /* the guide */ doc = core::include_str!(\"../x.md\"))]\n",
    ] {
        assert!(unknown(source), "{source}");
    }
}

#[test]
fn a_comment_inside_a_file_macro_in_doc_text_is_unknown() {
    for text in [
        "include_str! /* source */ (\"../docs/example.txt\")",
        "include_str /* source */ !(\"../docs/example.txt\")",
        "include_bytes! // source\n(\"data.bin\")",
        "r#include_str! /* source */ (\"x\")",
    ] {
        let found = in_text(text);
        assert!(matches!(found[..], [Read::Unknown(_)]), "{text}: {found:?}");
    }
    // Prose names the word with no comment after it.
    assert_eq!(in_text("files to include/exclude"), []);
    let source = "/// ```\n/// include_str! /* source */ (\"x.txt\");\n/// ```\npub fn f() {}\n";
    assert!(unknown(source));
}

#[test]
fn a_raw_identifier_names_the_same_attribute_or_macro() {
    assert_eq!(
        reads("#![cfg_attr(doctest, r#doc = include_str!(\"../guide.md\"))]\n").expect("lexes"),
        [Read::Docs("../guide.md".into())]
    );
    assert_eq!(
        reads("#![doc = r#include_str!(\"../guide.md\")]\n").expect("lexes"),
        [Read::Docs("../guide.md".into())]
    );
    for source in [
        "#![cfg_attr(doctest, r#doc = concat!(\"x\"))]\n",
        "#[r#path = \"../../shared/m.rs\"]\nmod m;\n",
        "r#include!(\"gen.rs\");\n",
    ] {
        assert!(unknown(source), "{source}");
    }
}

#[test]
fn the_modules_a_source_declares_are_named_unless_a_macro_makes_the_name() {
    let source = "#[cfg(doctest)]\npub mod extra;\nmod /* inline */ r#inner { mod deep; }\nmacro_rules! m { ($n:ident) => { mod $n; } }\n// mod hidden;\nconst S: &str = \"mod quoted;\";\n";
    let names = |names: &[Option<&str>]| -> Vec<Option<String>> {
        names.iter().map(|it| it.map(str::to_owned)).collect()
    };
    assert_eq!(
        modules(source).expect("lexes"),
        names(&[Some("extra"), Some("inner"), Some("deep"), None])
    );
}
