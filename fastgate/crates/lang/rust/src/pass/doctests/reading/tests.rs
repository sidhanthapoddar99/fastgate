use super::super::tests::{checkout, reach_of};
use fastgate_base::sync::lock;
use std::fs;
use std::sync::Mutex;

/// Every text that was worked out in this process.
pub(in super::super) static WORKED_OUT: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// How often a text that holds `mark` was worked out.
fn worked_out(mark: &str) -> usize {
    let texts = lock(&WORKED_OUT);
    texts.iter().filter(|text| text.contains(mark)).count()
}

/// A look at an unchanged checkout is made twice in a run, and works out no source again. The edit
/// after it counts at once.
#[test]
fn a_source_is_worked_out_once_until_its_text_changes() {
    let reads = "// once-per-text\nconst X: &str = include_str!(\"../../../docs/x.txt\");\n";
    let (_dir, root) = checkout(reads);
    let first = reach_of(&root).expect("a sure scan");
    assert!(first.contains(&root.join("docs/x.txt")), "{first:?}");
    assert_eq!(reach_of(&root), Ok(first));
    assert_eq!(worked_out("once-per-text"), 1);

    fs::write(root.join("docs/y.txt"), "y").expect("y");
    let edited = reads.replace("x.txt", "y.txt");
    fs::write(root.join("crates/a/src/lib.rs"), edited).expect("lib");
    let second = reach_of(&root).expect("a sure scan");
    assert!(second.contains(&root.join("docs/y.txt")), "{second:?}");
    assert!(!second.contains(&root.join("docs/x.txt")), "{second:?}");
    assert_eq!(worked_out("once-per-text"), 2);
}

/// Sources that say the same in two folders name the files of their own folders.
#[test]
fn the_same_text_in_two_folders_names_the_files_of_each() {
    let (_dir, root) = checkout("pub mod one;\npub mod two;\n");
    let source = root.join("crates/a/src");
    for folder in ["one", "two"] {
        fs::create_dir_all(source.join(folder)).expect("module");
        fs::write(source.join(folder).join("own.txt"), folder).expect("own");
        let text = "const OWN: &str = include_str!(\"own.txt\");\n";
        fs::write(source.join(folder).join("mod.rs"), text).expect("mod");
    }
    let found = reach_of(&root).expect("a sure scan");
    for folder in ["one", "two"] {
        assert!(
            found.contains(&source.join(folder).join("own.txt")),
            "{found:?}"
        );
    }
}
