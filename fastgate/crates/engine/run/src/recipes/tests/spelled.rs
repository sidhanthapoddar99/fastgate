//! The ways to write the same `writes`. Each names the same files, so an edit of one is seen.

use super::{NONE, Project};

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
    let (mut blocks, mut names, mut made) = (String::new(), Vec::new(), Vec::new());
    for (at, (file, way)) in ways.enumerate() {
        let (name, path) = (format!("way{at:02}"), format!("way{at:02}/{file}"));
        blocks += &format!(
            "  {name}:\n\
             \x20   run: [sh, -c, 'echo ways.{name} >> RAN; mkdir -p $(dirname {path}); cp in {path}']\n\
             \x20   reads: [in]\n\
             \x20   writes: ['{name}/{way}']\n"
        );
        names.push(format!("ways.{name}"));
        made.push(path);
    }
    let yaml = format!("blocks:\n{blocks}");
    let named = names.join(", ");
    let files = [("in", "one\n")];
    let project = Project::new(&[("ways", yaml)], &named, &files);
    assert_eq!(project.make(), names);
    assert_eq!(project.make(), NONE);
    for path in &made {
        project.write(path, "by hand\n");
    }
    assert_eq!(project.make(), names);
}
