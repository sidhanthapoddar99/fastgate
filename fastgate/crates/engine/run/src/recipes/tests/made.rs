//! What a block made, as the next look finds it: links by where they lead, and a record that is too
//! large to keep.

use super::{Moment, NONE, Project};

/// A copy of a project often links to the packages that stand beside it. Those are the work of their
/// installer, so the link counts by where it leads. Any other folder behind a link counts by its files.
#[test]
fn a_link_into_a_tools_cache_counts_by_where_it_leads() {
    if crate::test_process::reran() {
        return;
    }
    let recipe = "run: [[sh, -c, 'echo view >> RAN; mkdir -p view; cp in view/own; \
                  ln -sfn ../node_modules/one view/package; ln -sfn ../shared view/shared']]\n\
                  reads: [in]\nwrites: ['view/**']\n";
    let files = [
        ("in", "1\n"),
        ("node_modules/one/a", "1\n"),
        ("node_modules/two/a", "1\n"),
        ("shared/a", "1\n"),
        ("shared/node_modules/a", "1\n"),
        (".gitignore", "/node_modules/\n/view/\n"),
    ];
    let project = Project::new(&[("view", recipe.to_owned())], "view", &files);
    assert_eq!(project.make(), ["view"]);
    let made = project.with(None, |blocks| blocks.made_for("all.t", &Moment::default()));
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

/// Naming an output below a cache keeps it in the recipe beside the ordinary files.
/// The surrounding copy must not pull in the tool's own files.
#[test]
fn a_copy_counts_an_explicit_output_below_a_cache_and_skips_its_neighbours() {
    if crate::test_process::reran() {
        return;
    }
    let recipe = "run: [sh, -c, 'echo copy >> RAN; mkdir -p web/node_modules/.vite/deps; \
                  cp in web/own; cp in web/node_modules/.vite/deps/out.js']\n\
                  reads: [in]\nwrites: [web/**, web/node_modules/.vite/deps/**]\n";
    let files = [("in", "one"), (".gitignore", "web/\n")];
    let project = Project::new(&[("copy", recipe.into())], "copy", &files);
    assert_eq!(project.make(), ["copy"]);
    for dir in [
        "__pycache__",
        ".pytest_cache",
        ".mypy_cache",
        ".ruff_cache",
        ".cache",
        "node_modules/.vite/vitest",
        "node_modules/.vite-temp",
        "cargo",
        "go",
    ] {
        let folder = project.path("web").join(dir);
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("data"), "cache").unwrap();
    }
    let tag = fastgate_base::ignored::CARGO_TAG;
    project.write("web/cargo/CACHEDIR.TAG", tag);
    project.write("web/go/CACHEDIR.TAG", tag.lines().next().unwrap());
    let made = project.with(None, |blocks| blocks.made_for("all.t", &Moment::default()));
    let output = "web/node_modules/.vite/deps/out.js";
    assert_eq!(Vec::from_iter(made), [output, "web/own"]);
    assert_eq!(project.make(), NONE);
    project.write(output, "two");
    assert_eq!(project.make(), ["copy"]);
    project.write("web/go/CACHEDIR.TAG", "invalid tag");
    assert_eq!(project.make(), ["copy"]);
}

/// The recipe behind it still finds the files as they are, and not as an empty record has them.
#[test]
fn a_record_that_is_too_large_costs_only_its_own_recipe() {
    if crate::test_process::reran() {
        return;
    }
    // 5,200 names of 3,400 letters.
    let large = "run: [[sh, -c, 'echo large >> RAN; d=$(printf %0200d 0); \
                 for n in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17; do mkdir -p large/$d; \
                 cd large/$d; done 2>/dev/null; touch $(seq 5200)']]\n\
                 reads: [in]\nwrites: ['large/**']\n";
    let small = "recipes: [large]\nrun: [[sh, -c, 'echo small >> RAN; cp in small']]\n\
                 reads: [in]\nwrites: [small]\n";
    let recipes = [("large", large.to_owned()), ("small", small.to_owned())];
    let project = Project::new(&recipes, "small", &[("in", "1\n"), ("beside", "1\n")]);
    assert_eq!(project.make(), ["large", "small"]);
    project.write("beside", "2\n");
    let why = &project.due()[0].1;
    let unkept = "its record could not be kept: it takes ";
    assert!(why.starts_with(unkept), "{why}");
    assert_eq!(project.make(), ["large"]);
}
