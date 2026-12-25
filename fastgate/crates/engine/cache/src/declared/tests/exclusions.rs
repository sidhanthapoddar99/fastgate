use super::*;

fn write(fixture: &Fixture, relative: &str, content: &str) {
    let path = fixture.project.root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

#[test]
fn a_path_can_name_an_ignored_folder_inside_its_pattern() {
    only_the_source_moves("app/*/build/source.*", "app/package/build");
}

#[test]
fn a_path_can_name_an_ignored_folder_in_an_alternative() {
    only_the_source_moves("app/{build,src}/source.*", "app/build");
}

/// A boundary of `glob` has the source in `folder` and not the output beside it.
#[track_caller]
fn only_the_source_moves(glob: &str, folder: &str) {
    let fixture = owned_tree(&format!("'{glob}'"), "");
    let [source, output] = ["source.js", "output.js"].map(|name| format!("{folder}/{name}"));
    write(&fixture, &source, "before");
    write(&fixture, &output, "before");
    fixture.track();
    assert!(fixture.moves(&source, "after"));
    assert!(!fixture.moves(&output, "after"));
}
