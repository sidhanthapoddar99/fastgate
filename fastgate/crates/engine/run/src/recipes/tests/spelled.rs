//! The ways to write the same `writes`. Each names the same files, so an edit of one is seen.

use super::{NONE, Project, target};

/// A file that a block makes below a folder of its own, and the ways to say so there.
const WAYS: [(&str, &[&str]); 4] = [
    ("made", &["made", "./made", "m*"]),
    (
        "dist/made",
        &[
            "dist",
            "dist/",
            "dist/*",
            "dist/**",
            "dist/made",
            "di*",
            "{dist,x}",
        ],
    ),
    (
        "one/dist/made",
        &["one/dist", "*/dist", "*/dist/", "*/dist/**"],
    ),
    (
        "dist/assets/js/made",
        &[
            "dist",
            "dist/*",
            "dist/**",
            "dist/assets/",
            "dist/assets/js/made",
        ],
    ),
];

#[test]
fn an_edit_of_what_a_block_made_is_seen_however_writes_name_it() {
    if crate::test_process::reran() {
        return;
    }
    let ways = WAYS.iter().flat_map(|(file, ways)| {
        let each = move |way: &&'static str| (*file, *way);
        ways.iter().map(each)
    });
    let (mut recipes, mut names, mut made) = (String::new(), Vec::new(), Vec::new());
    for (at, (file, way)) in ways.enumerate() {
        let (name, path) = (format!("way{at:02}"), format!("way{at:02}/{file}"));
        recipes += &format!(
            "[recipe.{name}]\n\
             run = [['sh', '-c', 'echo {name} >> RAN; mkdir -p $(dirname {path}); cp in {path}']]\n\
             reads = ['in']\nwrites = ['{name}/{way}']\n"
        );
        names.push(name);
        made.push(path);
    }
    let boundary = format!("paths = ['**']\n{}", target(&format!("{names:?}")));
    let files = [
        ("in", "one\n"),
        (".fastgate/boundaries/all.toml", boundary.as_str()),
    ];
    let project = Project::new(&recipes, &files);
    assert_eq!(project.make(), names);
    assert_eq!(project.make(), NONE);
    for path in &made {
        project.write(path, "by hand\n");
    }
    assert_eq!(project.make(), names);
}
