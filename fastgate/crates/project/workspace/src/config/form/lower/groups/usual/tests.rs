//! What the migration asks, so a boundary whose tests never ran says `test: false`.

use crate::config::form::facts::Facts;
use crate::config::form::{lower, typed};
use crate::config::tree::yaml_doc;
use std::path::Path;

#[test]
fn a_boundary_is_untested_while_nothing_is_said_about_its_tests() {
    let folder = tempfile::tempdir().expect("a folder");
    for file in [
        "a/x.test.ts",
        "b/test_b.py",
        "c/test_c.py",
        "d/d.py",
        "e/test_e.py",
        "pytest.ini",
    ] {
        let path = folder.path().join(file);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("mkdir");
        std::fs::write(path, "").expect("write");
    }
    let text = "
min-version: 0.8.0
boundaries:
  a: { language: typescript, paths: [a/**] }
  b: { language: python, paths: [b/**] }
  c: { language: python, paths: [c/**], test: false }
  d: { language: python, paths: [d/**] }
  e: { language: python, paths: [e/**] }
  own: { language: python, paths: [own/**], uses: [e], test: { all: { files: [e/test_e.py] } } }
";
    let merged = yaml_doc::parse(text, Path::new("f.yaml")).expect("parses");
    let form = typed::whole(&merged).expect("reads");
    let facts = Facts::new(folder.path());
    let untested = lower::untested(&form, &merged, &facts);
    let named: Vec<_> = untested
        .iter()
        .map(|(name, file)| (name.as_str(), file.as_str()))
        .collect();
    assert_eq!(named, [("a", "a/x.test.ts"), ("b", "b/test_b.py")]);
}
