//! The project's own `.fastgate/` folder is fastgate's config, never a project folder: no
//! boundary that init writes has it, whatever it already holds.

use super::{GO_TEST, given};
use crate::config::form::keys::boundary::Boundary;
use crate::config::form::testing::read;

/// What a half-finished init, or a person, may have left in the folder before init runs.
const OWN: [(&str, &str); 2] = [
    (".fastgate/.gitignore", "local/\n"),
    (".fastgate/languages/go.yaml", ""),
];

/// The boundaries for `files` with the folder beside them, each a name and its paths.
fn paths(files: &[(&str, &str)]) -> Vec<(String, String)> {
    let found = given(&[files, &OWN].concat());
    let parts = found.parts.iter().zip(&found.boundaries);
    let each = parts.map(|(part, file)| {
        let paths = format!("{:?}", read::<Boundary>(&file.text).paths);
        assert!(!paths.contains(".fastgate"), "{paths}");
        (part.name.clone(), paths)
    });
    each.collect()
}

#[test]
fn no_boundary_has_the_folder() {
    let beside = paths(&[
        ("go.mod", "module example.com/shop\n"),
        ("shop_test.go", GO_TEST),
        ("tools/gen.go", "package tools\n"),
        ("web/go.mod", "module example.com/web\n"),
        ("web/a_test.go", GO_TEST),
    ]);
    let (name, root) = &beside[0];
    assert_eq!(name, "go");
    assert!(
        root.contains("\"*\"") && root.contains("tools/**"),
        "{root}"
    );
    paths(&[("go.mod", "module x\n"), ("a_test.go", GO_TEST)]);
    paths(&[
        ("api/go.mod", "module api\n"),
        ("api/a_test.go", GO_TEST),
        ("web/go.mod", "module web\n"),
        ("web/a_test.go", GO_TEST),
    ]);
}
