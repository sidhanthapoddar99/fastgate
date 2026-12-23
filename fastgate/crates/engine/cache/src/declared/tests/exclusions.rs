use super::*;

fn write(fixture: &Fixture, relative: &str, content: &str) {
    let path = fixture.project.root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

#[test]
fn an_owner_glob_can_name_an_ignored_folder_inside_its_pattern() {
    only_the_source_moves("app/*/build/source.*", "app/package/build");
}

#[test]
fn an_owner_glob_can_name_an_ignored_folder_in_an_alternative() {
    only_the_source_moves("app/{build,src}/source.*", "app/build");
}

/// A rule with `glob` alone gives the target the source in `folder` and not the output beside it.
#[track_caller]
fn only_the_source_moves(glob: &str, folder: &str) {
    let rule = format!("\n[[rule]]\npaths = [\"{glob}\"]\nowner = \"t\"\n");
    let fixture = owned_tree(r#""app/**""#, "", &rule);
    let [source, output] = ["source.js", "output.js"].map(|name| format!("{folder}/{name}"));
    write(&fixture, &source, "before");
    write(&fixture, &output, "before");
    fixture.track();
    assert!(fixture.moves(&source, "after"));
    assert!(!fixture.moves(&output, "after"));
}
