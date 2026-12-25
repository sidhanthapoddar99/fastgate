//! The other config files: each with its role and its keys, once, and only a config file can be
//! read through the view.

use super::*;

const SKIPS: &str =
    "- check: api.unit\n  case: api tests::slow\n  reason: down\n  until: 2099-01-01\n";

fn place() -> Place {
    Place::new()
        .put(".fastgate/skip.yaml", SKIPS)
        .put(".fastgate/local/boundaries/api.yaml", "limit: 9m\n")
        .put(".fastignore", "*.snap\n")
        .at_home(HOME, "reserve: { cpu: 50% }\n")
        .at_home("languages/rust.yaml", "share-builds: false\n")
}

#[test]
fn every_other_file_is_listed_once_with_its_role_and_keys() {
    let place = place();
    let read = place.read();
    let listed = read.sources.iter().map(|source| {
        let file = source
            .file
            .strip_prefix(place.root.parent().expect("a folder"));
        let file = file.expect("inside").display().to_string();
        (source.layer, file, source.role, source.keys.join(" "))
    });
    let want = [
        (
            Layer::Global,
            "home/languages/rust.yaml",
            "language",
            "languages.rust.share-builds",
        ),
        (
            Layer::Project,
            "project/.fastgate/boundaries/api.yaml",
            "boundary",
            "api.language api.lint api.paths api.slow.case-limit api.slow.only api.slow.when \
             api.unit.reads",
        ),
        (
            Layer::Project,
            "project/.fastgate/languages/rust.yaml",
            "language",
            "languages.rust.build-type",
        ),
        (
            Layer::Project,
            "project/.fastgate/skip.yaml",
            "skip list",
            "skip",
        ),
        (Layer::Project, "project/.fastignore", "ignore list", ""),
        (
            Layer::Local,
            "project/.fastgate/local/boundaries/api.yaml",
            "boundary",
            "api.limit",
        ),
    ];
    let want =
        want.map(|(layer, file, role, keys)| (layer, file.to_owned(), role, keys.to_owned()));
    assert_eq!(listed.collect::<Vec<_>>(), want);
}

#[test]
fn only_a_config_file_can_be_read() {
    let place = place().put("src/secret.txt", "no");
    let options = place.options();
    let read = |file: &str| config_file(&options, &place.root.join(file));
    assert_eq!(read(".fastgate/skip.yaml").as_deref(), Ok(SKIPS));
    assert_eq!(read(LOCAL).as_deref(), Ok(""), "it is not there yet");
    let refused = read("src/secret.txt").expect_err("not a config file");
    assert!(
        refused.contains("is not one of this project's config files"),
        "{refused}"
    );
}

/// A config that does not load is the one that a person needs to see.
#[test]
fn the_config_files_are_the_homes_and_the_projects_each_once_and_loaded_or_not() {
    for main in ["checks: { limit: 5m }\n", "checks: { limit: soon }\n"] {
        let place = place().put(MAIN, main);
        let files = config_files(&place.options());
        let names = files.iter().map(|file| {
            let file = file.strip_prefix(place.root.parent().expect("a folder"));
            file.expect("inside").display().to_string()
        });
        let want = [
            "home/fastgate.yaml",
            "home/languages/rust.yaml",
            "project/.fastgate/fastgate.yaml",
            "project/.fastgate/boundaries/api.yaml",
            "project/.fastgate/languages/rust.yaml",
            "project/.fastgate/skip.yaml",
            "project/.fastgate/local/boundaries/api.yaml",
            "project/.fastignore",
        ];
        assert_eq!(names.collect::<Vec<_>>(), want, "{main}");
    }
}
