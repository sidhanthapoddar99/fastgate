use super::build_program;
use std::collections::BTreeMap;

/// The build's migration tool is the file its own search path finds, so the template is keyed by
/// that file and not by the word alone.
#[test]
fn the_build_program_is_the_file_its_search_path_finds() {
    // A link to this test's own program is an executable on every system, with no copy made.
    let this = std::env::current_exe().unwrap();
    let near = |_| tempfile::tempdir_in(this.parent().unwrap()).unwrap();
    let (root, first, second) = (near(0), near(1), near(2));
    let tool = second
        .path()
        .join(format!("migrate{}", std::env::consts::EXE_SUFFIX));
    std::fs::hard_link(&this, &tool).unwrap();
    let search = std::env::join_paths([first.path(), second.path()]).unwrap();
    let env = BTreeMap::from([("PATH".to_owned(), search.into_string().unwrap())]);
    let argv = ["migrate".to_owned(), "up".to_owned()];
    assert_eq!(build_program(&argv, &env, root.path()), Some(tool));
    let none = BTreeMap::from([("PATH".to_owned(), first.path().display().to_string())]);
    assert_eq!(build_program(&argv, &none, root.path()), None);
}
