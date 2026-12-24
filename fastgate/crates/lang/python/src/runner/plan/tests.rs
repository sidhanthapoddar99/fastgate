use super::*;

/// A project with a test folder of its own, and a second one behind a link in it.
fn linked(to: &Path) -> (tempfile::TempDir, Vec<String>) {
    let root = tempfile::tempdir().expect("a folder");
    let at = |name: &str| root.path().join(name);
    for folder in ["tests", "core/tests"] {
        std::fs::create_dir_all(at(folder)).expect("a folder");
    }
    for name in ["tests/test_a.py", "core/tests/test_b.py"] {
        std::fs::write(at(name), "x".repeat(200)).expect("a file");
    }
    std::os::unix::fs::symlink(to, at("tests/core")).expect("a link");
    let names = ["core/tests/test_b.py", "tests/core", "tests/test_a.py"];
    (root, names.map(str::to_owned).to_vec())
}

/// The names of the files below `folder`, with the guessed time of each and the name it stays with.
fn below(to: &Path, folder: &str) -> Vec<(String, f64, Option<String>)> {
    let (root, files) = linked(to);
    let costs = sizes(root.path(), &files, &|name| name.starts_with(folder));
    let rows = costs.into_iter();
    rows.map(|(name, cost)| (name, cost.ms, cost.needs))
        .collect()
}

fn alone(name: &str) -> (String, f64, Option<String>) {
    (name.to_owned(), 2.0, None)
}

#[test]
fn a_test_file_behind_a_link_has_both_its_names_in_one_group() {
    let to = Path::new("../core/tests");
    let own = "core/tests/test_b.py";
    let link = ("tests/core/test_b.py".to_owned(), 0.0, Some(own.to_owned()));
    let all = [alone(own), link.clone(), alone("tests/test_a.py")];
    assert_eq!(below(to, ""), all);
    assert_eq!(below(to, "tests/"), all);
    assert_eq!(below(to, "core/"), [alone(own), link]);
}

#[test]
fn a_link_to_a_folder_around_it_or_outside_the_project_gives_no_second_name() {
    let elsewhere = tempfile::tempdir().expect("a folder");
    for to in [Path::new("."), Path::new(".."), elsewhere.path()] {
        let all = [alone("core/tests/test_b.py"), alone("tests/test_a.py")];
        assert_eq!(below(to, ""), all, "{}", to.display());
    }
}
