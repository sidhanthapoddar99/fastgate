use super::{Read, holds_example, modules, reads};

fn unknown(source: &str) -> bool {
    let found = reads(source).expect("lexes");
    found.iter().any(|read| matches!(read, Read::Unknown(_)))
}

#[test]
fn docs_with_an_example_are_unknown_however_the_example_is_written() {
    for source in [
        "/// ```\n/// let text = include_str!(\"../../docs/example.txt\");\n/// ```\npub fn f() {}\n",
        "//! ~~~\n//! assert!(true);\n//! ~~~\n",
        // A fence inside a list item or a quote.
        "/// 1. Run it:\n///\n///    ```\n///    assert!(true);\n///    ```\npub fn f() {}\n",
        "/// > ```\n/// > assert!(true);\n/// > ```\npub fn f() {}\n",
        // An indented code block, alone, after a list marker or a quote's `>`.
        "/// Text.\n///\n///     assert!(true);\npub fn f() {}\n",
        "/// -     assert!(true);\npub fn f() {}\n",
        "/// >     assert!(true);\npub fn f() {}\n",
        "/// Text.\n///\n/// \t\tassert!(true);\npub fn f() {}\n",
        // A doc string, with its fence spelled by escapes, or one column further in beside doc
        // comments.
        "#[doc = \"```\\nassert!(true);\\n```\"]\npub fn f() {}\n",
        "#[doc = \"\\x60\\x60\\x60\\nassert!(true);\\n\\u{60}``\"]\npub fn f() {}\n",
        "#[doc = r#\"```\"#]\npub fn f() {}\n",
        "/// Text.\n#[doc = \"\"]\n#[doc = \"    assert!(true);\"]\npub fn f() {}\n",
        // A line that only looks like a list item leaves a code block where it is.
        "/// Text\n/// 2. on.\n///\n///       assert!(true);\npub fn f() {}\n",
        "/// * * *\n///      assert!(true);\npub fn f() {}\n",
        "/// Text\n/// -\n///      assert!(true);\npub fn f() {}\n",
        "/// - a\n///\n/// Out of the list.\n///\n///      assert!(true);\npub fn f() {}\n",
        // Beside an included file, whose lines may be indented less.
        "#![doc = include_str!(\"../README.md\")]\n//!     assert!(true);\n",
    ] {
        assert!(unknown(source), "{source}");
    }
}

#[test]
fn docs_without_an_example_read_nothing() {
    // rustc records what `include_str!` in code reads, and a plain comment is no doc block.
    let source = "// include_str!(\"x\")\nconst X: &str = include_str!(\"y\");\n\
/// `include_str!` reads a file, and `` ` `` is a backtick.\n\
///\n\
/// 1. A step\n\
///    that goes on.\n\
///    - A point\n\
///      that goes on.\n\
/// > A quote.\n\
#[doc = \"   Three columns in.\"]\n\
pub fn f() {}\n\
    /// Docs of an item indented with its code.\n\
    ///    Three columns past the shared one.\n\
    fn g() {}\n";
    assert_eq!(reads(source).expect("lexes"), []);
}

#[test]
fn a_block_doc_comment_is_unknown() {
    assert!(unknown("/** Docs. */\npub fn f() {}\n"));
    assert!(unknown("/*! Docs. */\n"));
}

#[test]
fn an_included_file_holds_an_example_from_three_columns_in() {
    assert!(holds_example("Text.\n\n```\nassert!(true);\n```\n"));
    // rustdoc may count its lines one column further in, and share no indent.
    assert!(holds_example("Text.\n\n   assert!(true);\n"));
    assert!(!holds_example(
        "Text.\n\n  Two columns in.\n\n- A point\n  that goes on.\n"
    ));
}

#[test]
fn a_doc_string_the_scan_cannot_unescape_is_unknown() {
    for source in [
        "#[doc = \"\\q\"]\npub fn f() {}\n",
        "#[doc = \"\\x80\"]\npub fn f() {}\n",
        "#[doc = b\"x\"]\npub fn f() {}\n",
    ] {
        assert!(unknown(source), "{source}");
    }
    let joined = "#[doc = \"A line \\\n      that goes on, \\u{2014} and on.\"]\npub fn f() {}\n";
    assert_eq!(reads(joined).expect("lexes"), []);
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
