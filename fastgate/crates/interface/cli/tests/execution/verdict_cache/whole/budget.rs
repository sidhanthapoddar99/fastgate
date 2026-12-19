use super::{COMMAND, Project, commit, fs, why};

#[test]
fn the_run_and_why_name_the_folder_that_crossed_the_ignored_limit() {
    let project = Project::command(COMMAND);
    project.write(".gitignore", "/first/\n/last/\n");
    commit(project.root(), "two ignored roots");
    // Git gives these roots in path order. The largest is not the one
    // whose nested listing takes the shared count over the limit.
    for (folder, entries) in [("first", 40_000), ("last/data", 10_001)] {
        let dir = project.root().join(folder);
        fs::create_dir_all(&dir).unwrap();
        for i in 0..entries {
            fs::File::create(dir.join(i.to_string())).unwrap();
        }
    }
    let report = project.fresh("shared ignored budget");
    let check = |text: &str| {
        assert!(
            text.contains("50,000") && text.contains("last/data"),
            "{text}"
        );
        assert!(!text.contains("holds most"), "{text}");
    };
    check(why(&report));
    let out = project
        .sample
        .kept_command()
        .args(["why", "t"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    check(&String::from_utf8_lossy(&out.stdout));
}
