use super::*;
use std::fs;

struct Tree(tempfile::TempDir);

impl Tree {
    fn new(files: &[&str]) -> Self {
        let dir = tempfile::tempdir().expect("a folder");
        for file in files {
            let path = dir.path().join(file);
            fs::create_dir_all(path.parent().expect("a folder")).expect("its folder");
            fs::write(path, "").expect("a file");
        }
        Self(dir)
    }

    fn at(&self, path: &str) -> String {
        format!("{}/{path}", self.0.path().display())
    }
}

#[test]
fn a_new_header_in_an_earlier_folder_changes_a_look() {
    let tree = Tree::new(&["src/a.c", "far/x.h"]);
    fs::create_dir(tree.at("near")).expect("near");
    let includes = Includes {
        quoted: vec!["x.h".to_owned()],
        ..Includes::default()
    };
    let (source, header) = (tree.at("src/a.c"), tree.at("far/x.h"));
    let source_includes = Includes::default();
    let read = [
        Read {
            path: &source,
            includes: &includes,
        },
        Read {
            path: &header,
            includes: &source_includes,
        },
    ];
    let looks = Looks::of(
        &read,
        vec![tree.at("near"), tree.at("far")],
        false,
        Path::new("/"),
    );
    assert_eq!(looks.names, [("01".to_owned(), "x.h".to_owned())]);
    assert!(looks.hold(Path::new("/")));
    fs::write(tree.at("near/x.h"), "").expect("a header that hides");
    assert!(!looks.hold(Path::new("/")));
    fs::remove_file(tree.at("near/x.h")).expect("it goes");
    // One beside the source comes before every folder.
    fs::write(tree.at("src/x.h"), "").expect("a header beside");
    assert!(!looks.hold(Path::new("/")));
    assert!(looks.listed().contains(&tree.at("near")));
    assert!(looks.listed().contains(&tree.at("src")));
}

#[test]
fn a_computed_name_looks_for_every_file_read_in_every_folder() {
    let tree = Tree::new(&["src/a.c", "far/sub/x.h"]);
    let computed = Includes {
        computed: true,
        ..Includes::default()
    };
    let (source, header) = (tree.at("src/a.c"), tree.at("far/sub/x.h"));
    let none = Includes::default();
    let read = [
        Read {
            path: &source,
            includes: &computed,
        },
        Read {
            path: &header,
            includes: &none,
        },
    ];
    let looks = Looks::of(
        &read,
        vec![tree.at("near"), tree.at("far")],
        false,
        Path::new("/"),
    );
    let names: Vec<&str> = looks.names.iter().map(|(_, name)| name.as_str()).collect();
    assert!(
        names.contains(&"sub/x.h") && names.contains(&"x.h"),
        "{names:?}"
    );
    fs::create_dir_all(tree.at("near/sub")).expect("near");
    fs::write(tree.at("near/sub/x.h"), "").expect("a header that hides");
    assert!(!looks.hold(Path::new("/")));
}
