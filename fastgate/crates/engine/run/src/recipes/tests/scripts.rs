//! The scripts behind the script that a block names, and the folders that its command names.

use super::{NONE, Project, git};

fn project(command: &str, script: &str, more: &[(&str, &str)]) -> Project {
    reading("reads: [in]", command, script, more)
}

fn reading(reads: &str, command: &str, script: &str, more: &[(&str, &str)]) -> Project {
    let recipe = format!("run: [{command}]\n{reads}\nwrites: [gen.out]\n");
    let script = format!("echo gen >> $1\n{script}\n");
    let mut files = vec![
        ("in", "one\n"),
        ("other", "one\n"),
        ("s/gen.sh", script.as_str()),
    ];
    files.extend(more);
    Project::new(&[("gen", recipe)], "gen", &files)
}

const RUN: &str = "[sh, s/gen.sh, RAN]";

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
        &format!("{RUN}, [cp, image/a, gen.out], [ls, image, '{{project}}', .]"),
        "",
        &[("image/a", "1\n"), ("image/deep/b", "1\n")],
    );
    each_counts(&project, &["image/a", "image/deep/b"]);
}

/// `reads` says what the commands open, so a name that nobody can follow adds nothing. A language
/// lets a block go without `reads`.
#[test]
fn a_script_that_builds_a_name_counts_every_file_only_without_reads() {
    if crate::test_process::reran() {
        return;
    }
    let edited = |reads: &str| {
        let script = "tool=$(cat in).sh\nsh s/$tool > gen.out";
        let project = reading(reads, RUN, script, &[("s/one.sh", "echo 1\n")]);
        assert_eq!(project.make(), ["gen"], "{reads}");
        project.write("s/one.sh", "echo 2\n");
        let due = project.due().first().map(|(_, why)| why.clone());
        let told = crate::verdict_cache::check_scripts(&project.loaded);
        let told: Vec<_> = told.into_iter().map(|told| told.cause).collect();
        (due, told)
    };
    for reads in ["reads: [in]", "reads: []"] {
        assert_eq!(edited(reads), (None, Vec::new()), "{reads}");
    }
    let (due, told) = edited("language: python");
    let due = due.unwrap();
    assert!(
        due.starts_with("`s/one.sh` changed. Every file counts, because `s/gen.sh:"),
        "{due}"
    );
    assert!(due.ends_with("in `reads`"), "{due}");
    assert_eq!(told.len(), 1, "{told:#?}");
    assert!(
        told[0].contains("the recipe `gen` runs `s/gen.sh:"),
        "{told:#?}"
    );
    assert!(told[0].ends_with("in `reads`"), "{told:#?}");
}

/// A glob means what Git lists, so that it never takes in what another recipe or a tool leaves.
#[test]
fn a_file_that_git_ignores_counts_only_by_its_full_name() {
    if crate::test_process::reran() {
        return;
    }
    let moved = |reads: &str| {
        let ignored = [(".gitignore", "gen.out\n*.log\n"), ("run.log", "one\n")];
        let project = reading(reads, RUN, "echo > gen.out", &ignored);
        assert_eq!(project.make(), ["gen"], "{reads}");
        assert_eq!(project.make(), NONE, "{reads}");
        project.write("run.log", "two\n");
        let selected = project.with(None, |blocks| {
            blocks.moved((&[], &Default::default()), None)
        });
        let due = project.due().first().map(|(_, why)| why.clone());
        (due, selected.get("gen").cloned())
    };
    assert_eq!(moved("reads: ['**']"), (None, None));
    let due = Some("`run.log` changed".to_owned());
    let named = moved("reads: ['**', run.log]");
    assert_eq!(named, (due, Some("run.log".to_owned())));
}

/// What Git says is in no file that the block names, so only asking it again tells.
#[test]
fn a_script_that_asks_git_for_a_version_runs_again_for_a_new_tag() {
    if crate::test_process::reran() {
        return;
    }
    let project = project(RUN, "git describe --tags --always > gen.out", &[]);
    let root = &project.loaded.root;
    git(root, &["add", "--all"]);
    git(root, &["commit", "--quiet", "-m", "one"]);
    assert_eq!(project.make(), ["gen"]);
    assert_eq!(project.make(), NONE);
    git(root, &["tag", "v1"]);
    assert_eq!(project.make(), ["gen"]);
    assert_eq!(project.make(), NONE);
}

#[test]
fn a_link_to_a_folder_counts_by_where_it_leads_when_every_file_counts() {
    if crate::test_process::reran() {
        return;
    }
    let script = "tool=$(cat in).sh\nsh s/$tool > gen.out";
    let files = [("s/one.sh", "echo 1\n"), ("a/x", ""), ("b/x", "")];
    let project = reading("language: python", RUN, script, &files);
    let link = project.path("link");
    std::os::unix::fs::symlink("a", &link).unwrap();
    assert_eq!(project.make(), ["gen"]);
    assert_eq!(project.make(), NONE);
    std::fs::remove_file(&link).unwrap();
    std::os::unix::fs::symlink("b", &link).unwrap();
    assert_eq!(project.make(), ["gen"]);
}

/// An ignored script named by a recipe's command counts in both its key and selection.
#[test]
fn an_ignored_script_named_by_a_recipe_selects_and_reruns_it() {
    if crate::test_process::reran() {
        return;
    }
    let files = [
        (".gitignore", "gen.out\n/build/\n"),
        ("build/gen.sh", "echo gen >> \"$1\"\necho one > gen.out\n"),
    ];
    let project = reading(
        "reads: [in]",
        "['sh', 'build/gen.sh', 'RAN']",
        "echo one > gen.out",
        &files,
    );
    assert_eq!(project.make(), ["gen"]);
    assert_eq!(project.make(), NONE);
    project.write("build/gen.sh", "echo gen >> \"$1\"\necho two > gen.out\n");
    let selected = project.with(None, |blocks| {
        blocks.moved((&[], &Default::default()), None)
    });
    assert_eq!(
        selected.get("gen").map(String::as_str),
        Some("build/gen.sh")
    );
    assert_eq!(project.make(), ["gen"]);
}

/// An edit or deletion of a file in a recipe's `writes` selects the recipe, whether tracked or
/// ignored.
#[test]
fn a_changed_output_of_a_recipe_selects_it() {
    if crate::test_process::reran() {
        return;
    }
    let files = [(".gitignore", "gen.out\n")];
    let project = reading("reads: [in]", RUN, "echo one > gen.out", &files);
    assert_eq!(project.make(), ["gen"]);
    assert_eq!(project.make(), NONE);
    let clean = project.with(None, |blocks| {
        blocks.moved((&[], &Default::default()), None)
    });
    assert_eq!(clean.get("gen"), None);
    project.write("gen.out", "tampered\n");
    let edited = project.with(None, |blocks| {
        blocks.moved((&[], &Default::default()), None)
    });
    assert_eq!(edited.get("gen").map(String::as_str), Some("gen.out"));
    std::fs::remove_file(project.path("gen.out")).unwrap();
    let gone = project.with(None, |blocks| {
        blocks.moved((&[], &Default::default()), None)
    });
    assert_eq!(gone.get("gen").map(String::as_str), Some("gen.out"));
}

/// Most often a command names an ignored folder because it writes there, and a walk through it
/// costs as much as it holds. So only `reads` make its files count.
#[test]
fn an_ignored_folder_that_a_command_names_counts_only_by_reads() {
    if crate::test_process::reran() {
        return;
    }
    let files = [
        (".gitignore", "gen.out\n/build/\n"),
        ("build/deep/a", "one\n"),
    ];
    for (reads, due) in [("reads: [in]", &NONE[..]), ("reads: [in, build]", &["gen"])] {
        let run = "[sh, -c, 'echo gen >> RAN; ls \"$0\"; echo > gen.out', build]";
        let project = reading(reads, run, "", &files);
        assert_eq!(project.make(), ["gen"], "{reads}");
        assert_eq!(project.make(), NONE, "{reads}");
        project.write("build/deep/a", "two\n");
        assert_eq!(project.make(), due, "{reads}");
    }
}
