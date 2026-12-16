//! The project's own `.fastgate/` folder is fastgate's config, never a project folder: no layout
//! init writes gives it a lane, whatever it already holds.

use super::{GO_TEST, all_built};

/// What a half-finished init, or a person, may have left in the folder before init runs.
const OWN: [(&str, &str); 3] = [
    (".fastgate/.gitignore", "local/\n"),
    (
        ".fastgate/targets/example.toml",
        include_str!("../example.toml"),
    ),
    (".fastgate/reads.toml", ""),
];

/// The lanes init writes for `files` with the folder beside them, each a lane's name and paths.
fn lanes(files: &[(&str, &str)]) -> Vec<(String, Vec<String>)> {
    let mut all = files.to_vec();
    all.extend(OWN);
    let found = all_built(&all);
    found
        .lanes
        .iter()
        .map(|lane| (lane.name.clone(), lane.paths.iter().cloned().collect()))
        .collect()
}

fn no_lane_names_the_folder(lanes: &[(String, Vec<String>)]) {
    for (name, paths) in lanes {
        assert!(
            !paths.iter().any(|path| path.contains(".fastgate")),
            "{name}: {paths:?}"
        );
    }
}

#[test]
fn a_root_project_beside_a_nested_one_gives_the_folder_no_lane() {
    let lanes = lanes(&[
        ("go.mod", "module example.com/shop\n"),
        ("shop_test.go", GO_TEST),
        ("tools/gen.go", "package tools\n"),
        ("web/go.mod", "module example.com/web\n"),
        ("web/a_test.go", GO_TEST),
    ]);
    no_lane_names_the_folder(&lanes);
    let root = &lanes.iter().find(|(name, _)| name == "scope-go").unwrap().1;
    assert_eq!(root, &["*", "tools/**"], "{lanes:?}");
}

#[test]
fn a_root_project_alone_and_nested_projects_alone_give_the_folder_no_lane() {
    let alone = lanes(&[("go.mod", "module x\n"), ("a_test.go", GO_TEST)]);
    no_lane_names_the_folder(&alone);
    assert_eq!(alone[0].1, ["**"]);
    let nested = lanes(&[
        ("api/go.mod", "module api\n"),
        ("api/a_test.go", GO_TEST),
        ("web/go.mod", "module web\n"),
        ("web/a_test.go", GO_TEST),
    ]);
    no_lane_names_the_folder(&nested);
}
