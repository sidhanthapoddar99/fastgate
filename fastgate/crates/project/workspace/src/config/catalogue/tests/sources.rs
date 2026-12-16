//! The project's other config files: each kind with its role and keys, once, and only those
//! files and the layers' own can be read through the view.

use super::Place;
use crate::config::catalogue::{Layer, config_file};
use crate::config::load::settings_file::{FILE_NAME, FOLDER, HEADER};

const PROJECT: &str = "\
[general]
include = ['ci/fastgate.ci.toml']

[boundary.core]
paths = \"fastgate.file\"

[target.py]
boundary = 'core'
runner = 'pytest'
";

/// Every kind of other file, beside the project's own.
fn every_kind() -> Place {
    let place = Place::new(PROJECT);
    let put = |name: &str, text: &str| {
        let file = place.root.join(name);
        std::fs::create_dir_all(file.parent().expect("a folder")).expect("folder");
        std::fs::write(file, text).expect("file");
    };
    put("ci/fastgate.ci.toml", "[test]\nbudget = '4m'\n");
    put(
        ".fastgate/targets/web.toml",
        "[target.web]\nboundary = 'core'\nrunner = 'pytest'\n",
    );
    put(
        ".fastgate/skip.toml",
        "[[skip]]\ntarget = 'py'\ncase = 'tests/test_pay.py test_refund'\nreason = 'down'\nuntil = 2099-01-01\n",
    );
    put(".fastgate/local/mine.toml", "[test]\nthreads = 4\n");
    put(
        &format!("{FOLDER}/core/{FILE_NAME}"),
        &format!("{HEADER}[paths]\nsrc/**\n"),
    );
    place
}

#[test]
fn every_other_file_is_listed_once_with_its_role_and_keys() {
    let place = every_kind();
    let read = place.read();
    assert!(read.problems.is_empty(), "{:?}", read.problems);
    let role = |name: &str| {
        let file = place.root.join(name);
        let found: Vec<_> = read.sources.iter().filter(|s| s.file == file).collect();
        assert_eq!(found.len(), 1, "{name}: {:?}", read.sources);
        found[0].clone()
    };
    let include = role("ci/fastgate.ci.toml");
    assert_eq!((include.role, include.layer), ("include", Layer::Project));
    assert_eq!(include.keys, ["test.budget"]);
    let target = role(".fastgate/targets/web.toml");
    assert_eq!(target.role, "target file");
    assert!(
        target.keys.contains(&"target.web.runner".to_owned()),
        "{:?}",
        target.keys
    );
    assert_eq!(role(".fastgate/skip.toml").role, "skip list");
    let local = role(".fastgate/local/mine.toml");
    assert_eq!((local.role, local.layer), ("local file", Layer::Local));
    let settings = role(&format!("{FOLDER}/core/{FILE_NAME}"));
    assert_eq!(
        (settings.role, settings.layer),
        ("boundary settings", Layer::Project)
    );
    // The three files a person edits by key are not among the others.
    let own = place.root.join(crate::config::load::PROJECT_FILE);
    assert!(read.sources.iter().all(|s| s.file != own));
}

#[test]
fn only_the_project_s_config_files_can_be_read() {
    let place = every_kind();
    let options = place.options();
    let include = place.root.join("ci/fastgate.ci.toml");
    assert_eq!(
        config_file(&options, &include).expect("an include"),
        "[test]\nbudget = '4m'\n"
    );
    // A layer's own file that is not there yet reads as empty.
    let local = place.root.join(crate::config::load::LOCAL_FILE);
    assert_eq!(config_file(&options, &local).expect("the local file"), "");
    let other = place.root.join("src/secret.txt");
    std::fs::create_dir_all(other.parent().expect("a folder")).expect("folder");
    std::fs::write(&other, "no").expect("file");
    let refused = config_file(&options, &other).expect_err("not a config file");
    assert!(
        refused.contains("is not one of this project's config files"),
        "{refused}"
    );
}
