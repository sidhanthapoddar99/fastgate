//! The scripts behind the script that a block names, and the folders that its command names.

use super::{NONE, Project, target};

fn project(command: &str, script: &str, more: &[(&str, &str)]) -> Project {
    let recipe = format!("[recipe.gen]\nrun = [{command}]\nreads = ['in']\nwrites = ['gen.out']\n");
    let boundary = format!("paths = ['**']\n{}", target("['gen']"));
    let script = format!("echo gen >> $1\n{script}\n");
    let mut files = vec![
        ("in", "one\n"),
        ("other", "one\n"),
        ("s/gen.sh", script.as_str()),
        (".fastgate/boundaries/all.toml", boundary.as_str()),
    ];
    files.extend(more);
    Project::new(&recipe, &files)
}

const RUN: &str = "['sh', 's/gen.sh', 'RAN']";

fn each_counts(project: &Project, paths: &[&str]) {
    assert_eq!(project.make(), ["gen"]);
    assert_eq!(project.make(), NONE);
    for path in paths {
        let text = std::fs::read_to_string(project.path(path)).unwrap();
        project.write(path, &format!("{text}# more\n"));
        assert_eq!(project.due()[0].1, format!("`{path}` changed"));
        assert_eq!(project.make(), ["gen"]);
    }
    project.write("other", "two\n");
    assert_eq!(project.make(), NONE);
}

#[test]
fn a_script_counts_with_each_script_that_it_sources_or_starts() {
    if crate::test_process::reran() {
        return;
    }
    let project = project(
        RUN,
        ". s/part.sh\nsh s/last.sh",
        &[
            ("s/part.sh", "echo part > gen.out\n"),
            ("s/last.sh", "sh s/deep.sh\n"),
            ("s/deep.sh", "echo deep >> gen.out\n"),
        ],
    );
    each_counts(&project, &["s/part.sh", "s/last.sh", "s/deep.sh"]);
}

#[test]
fn a_folder_that_a_command_names_counts_but_never_the_whole_project() {
    if crate::test_process::reran() {
        return;
    }
    let project = project(
        &format!("{RUN}, ['cp', 'image/a', 'gen.out'], ['ls', 'image', '{{project}}', '.']"),
        "",
        &[("image/a", "1\n"), ("image/deep/b", "1\n")],
    );
    each_counts(&project, &["image/a", "image/deep/b"]);
}

#[test]
fn a_script_that_builds_a_name_counts_every_file_and_check_says_so() {
    if crate::test_process::reran() {
        return;
    }
    let script = "tool=$(cat in).sh\nsh s/$tool > gen.out";
    let project = project(RUN, script, &[("s/one.sh", "echo 1\n")]);
    assert_eq!(project.make(), ["gen"]);
    project.write("s/one.sh", "echo 2\n");
    assert_eq!(project.due()[0].1, "`s/one.sh` changed");
    let told = crate::verdict_cache::check_scripts(&project.loaded);
    assert_eq!(told.len(), 1, "{told:#?}");
    let said = &told[0].cause;
    assert!(said.contains("the recipe `gen` runs `s/gen.sh:"), "{said}");
}
