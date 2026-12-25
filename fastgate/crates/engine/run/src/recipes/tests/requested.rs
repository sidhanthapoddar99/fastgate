//! What a block asks for, and that its cleanup sees the same values at every end.

use super::{NONE, Project, target};
use crate::recipes::Moment;
use std::path::Path;

/// A block that notes what it was given, and whose cleanup notes it too.
fn project(end: &str) -> Project {
    let recipe = format!(
        "[recipe.a]\nreads = ['in']\nwrites = ['a.out']\n\
         request = {{ AT = 'port', TO = 'port', NAME = 'name', DIR = 'folder' }}\n\
         run = [['sh', '-c', 'echo x > $DIR/x; echo a > a.out; \
         echo run $AT $TO $NAME $DIR >> RAN.given; {end}']]\n\
         cleanup = [['sh', '-c', 'echo end $AT $TO {{NAME}} $DIR >> RAN.given; ls $DIR >> RAN'], \
         ['sh', '-c', 'echo second >> RAN']]\n"
    );
    let boundary = format!("paths = ['**']\n{}", target("['a']"));
    let files = [
        ("in", "one\n"),
        (".fastgate/boundaries/all.toml", boundary.as_str()),
    ];
    Project::new(&recipe, &files)
}

fn given(project: &Project) -> Vec<Vec<String>> {
    let path = project.dir.path().join("ran.given");
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let words = |line: &str| line.split(' ').map(str::to_owned).collect();
    text.lines().map(words).collect()
}

#[test]
fn each_run_gets_values_of_its_own_and_cleans_up_with_them() {
    if crate::test_process::reran() {
        return;
    }
    let project = project("true");
    assert_eq!(project.make(), ["second", "x"]);
    assert_eq!(project.make(), NONE, "its values are no part of its key");
    project.write("in", "two\n");
    project.make();
    let given = given(&project);
    let [first, first_end, second, second_end] = given.as_slice() else {
        panic!("{given:?}");
    };
    assert_eq!((first[0].as_str(), first_end[0].as_str()), ("run", "end"));
    assert_eq!(first[1..], first_end[1..]);
    assert_eq!(second[1..], second_end[1..]);
    assert_ne!(first[1], first[2], "two ports");
    assert_ne!(first[3], second[3], "the names");
    assert!(first[1].parse::<u16>().is_ok(), "{first:?}");
    assert!(first[3].starts_with("fastgate-"), "{first:?}");
    assert!(!Path::new(&first[4]).exists(), "its folder is deleted");
}

#[test]
fn the_commands_of_one_run_share_a_folder_that_is_gone_afterwards() {
    if crate::test_process::reran() {
        return;
    }
    let recipe = "[recipe.a]\nreads = ['in']\nwrites = ['a.out']\n\
                  run = [['sh', '-c', 'echo kept > $FASTGATE_RUN_DIR/x'], \
                  ['sh', '-c', 'cp $FASTGATE_RUN_DIR/x a.out; echo $FASTGATE_RUN_DIR > RAN']]\n";
    let boundary = format!("paths = ['**']\n{}", target("['a']"));
    let files = [
        ("in", ""),
        (".fastgate/boundaries/all.toml", boundary.as_str()),
    ];
    let project = Project::new(recipe, &files);
    let folder = project.make();
    let made = std::fs::read_to_string(project.path("a.out")).unwrap();
    assert_eq!(made, "kept\n");
    assert!(!Path::new(&folder[0]).exists(), "{folder:?}");
}

#[test]
fn a_block_that_fails_cleans_up_too() {
    if crate::test_process::reran() {
        return;
    }
    let ran = project("exit 3").make();
    assert_eq!(ran, ["!a: `sh` ended with status 3", "second", "x"]);
}

#[test]
fn the_next_run_cleans_up_what_a_run_that_is_gone_left() {
    if crate::test_process::reran() {
        return;
    }
    let project = project("true");
    let left = project.with(Some("gone"), |blocks| {
        let moment = Moment::default();
        blocks
            .begin("a", project.dir.path(), &moment)
            .given
            .unwrap()
    });
    // Its folder went with it, so the first cleanup fails, and the block runs all the same.
    std::fs::remove_dir_all(&left["DIR"]).unwrap();
    assert_eq!(project.make(), ["second", "second", "x"]);
    let given = given(&project);
    let names: Vec<_> = given.iter().map(|line| (&*line[0], &*line[3])).collect();
    assert_eq!(names[0], ("end", left["NAME"].as_str()));
    assert_eq!((names[1].0, names[2].0), ("run", "end"));
    assert_ne!(names[1].1, left["NAME"]);
}
