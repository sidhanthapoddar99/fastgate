//! A file that is written while a block runs, and one that was written just before.

use super::{Moment, NONE, Project, copies, target};

#[test]
fn an_input_that_was_written_while_the_block_ran_has_it_run_again() {
    if crate::test_process::reran() {
        return;
    }
    let boundary = format!("paths = ['**']\n{}", target("['a']"));
    let recipe = "[recipe.a]\nrun = [['sh', '-c', 'echo a >> RAN; cp in a.out; echo b > in']]\n\
                  reads = ['in']\nwrites = ['a.out']\n";
    let files = [
        ("in", "one\n"),
        (".fastgate/boundaries/all.toml", boundary.as_str()),
    ];
    let project = Project::new(recipe, &files);
    assert_eq!(project.make(), ["a"]);
    // The old content is back, but the block may have read the other one.
    project.write("in", "one\n");
    let why = "a file that it depends on was written while it last ran";
    assert_eq!(project.due(), [("a".into(), why.into())]);
}

#[test]
fn an_edit_right_before_a_long_run_does_not_have_it_run_twice() {
    if crate::test_process::reran() {
        return;
    }
    let boundary = format!("paths = ['**']\n{}", target("['a']"));
    // When it ends, the edit is no longer too new for its times to vouch for it.
    let recipe =
        copies("a", "in", "a.out", "reads = ['in']").replace("; head", "; sleep 2.2; head");
    let files = [
        ("in", "one\n"),
        (".fastgate/boundaries/all.toml", boundary.as_str()),
    ];
    let project = Project::new(&recipe, &files);
    assert_eq!(project.make(), ["a"]);
    assert_eq!(project.make(), NONE);
}

/// A copy of a project often links to the packages that stand beside it. Those are the work of their
/// installer, so the link counts by where it leads. Any other folder behind a link counts by its files.
#[test]
#[cfg(unix)]
fn a_link_into_a_tools_cache_counts_by_where_it_leads() {
    if crate::test_process::reran() {
        return;
    }
    let boundary = format!("paths = ['**']\n{}", target("['view']"));
    let recipe = "[recipe.view]\nrun = [['sh', '-c', 'echo view >> RAN; mkdir -p view; cp in view/own; \
                  ln -sfn ../node_modules/one view/package; ln -sfn ../shared view/shared']]\n\
                  reads = ['in']\nwrites = ['view/**']\n";
    let files = [
        ("in", "1\n"),
        ("node_modules/one/a", "1\n"),
        ("node_modules/two/a", "1\n"),
        ("shared/a", "1\n"),
        ("shared/node_modules/a", "1\n"),
        (".gitignore", "/node_modules/\n/view/\n"),
        (".fastgate/boundaries/all.toml", boundary.as_str()),
    ];
    let project = Project::new(recipe, &files);
    assert_eq!(project.make(), ["view"]);
    let made = project.with(None, |blocks| blocks.made_for("t", &Moment::default()));
    let made: Vec<_> = made.iter().map(String::as_str).collect();
    assert_eq!(made, ["view/own", "view/package", "view/shared/a"]);
    project.write("node_modules/one/a", "2\n");
    assert_eq!(project.make(), NONE);
    project.write("shared/a", "2\n");
    let why = "a file that it made is gone or was changed";
    assert_eq!(project.due()[0].1, why);
    assert_eq!(project.make(), ["view"]);
    std::fs::remove_file(project.path("view/package")).unwrap();
    std::os::unix::fs::symlink("../node_modules/two", project.path("view/package")).unwrap();
    assert_eq!(project.due()[0].1, why);
}

/// The recipe behind it still finds the files as they are, and not as an empty record has them.
#[test]
#[cfg(unix)]
fn a_record_that_is_too_large_costs_only_its_own_recipe() {
    if crate::test_process::reran() {
        return;
    }
    let boundary = format!("paths = ['**']\n{}", target("['small']"));
    // 5,200 names of 3,400 letters.
    let recipes = "[recipe.large]\nrun = [['sh', '-c', 'echo large >> RAN; d=$(printf %0200d 0); \
                   for n in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17; do mkdir -p large/$d; \
                   cd large/$d; done 2>/dev/null; touch $(seq 5200)']]\n\
                   reads = ['in']\nwrites = ['large/**']\n\
                   [recipe.small]\ndepends-on = ['large']\nrun = [['sh', '-c', 'echo small >> RAN; \
                   cp in small']]\nreads = ['in']\nwrites = ['small']\n";
    let files = [
        ("in", "1\n"),
        ("beside", "1\n"),
        (".fastgate/boundaries/all.toml", boundary.as_str()),
    ];
    let project = Project::new(recipes, &files);
    assert_eq!(project.make(), ["large", "small"]);
    project.write("beside", "2\n");
    let why = &project.due()[0].1;
    let unkept = "its record could not be kept: it takes ";
    assert!(why.starts_with(unkept), "{why}");
    assert_eq!(project.make(), ["large"]);
}
