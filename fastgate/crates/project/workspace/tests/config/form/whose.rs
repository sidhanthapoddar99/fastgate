//! Which checks a file of the config can change, and what only this checkout or this run has.

use super::Project;
use std::path::Path;
use std::time::{Duration, Instant};

fn project() -> Project {
    let web = "paths: [web/**]\nuses: [base]\ncustom:\n  \
               ui: { type: test, run: [web], resources: [data.store], recipes: [site] }\n  \
               fast: { type: test, run: [fast] }\n";
    Project::new(&[
        (".fastgate/boundaries/web.yaml", web),
        (
            ".fastgate/boundaries/side.yaml",
            "paths: [side/**]\ncustom:\n  ui: { type: test, run: [side] }\n",
        ),
        (".fastgate/boundaries/base.yaml", "paths: [base/**]\n"),
        (
            ".fastgate/resources/data.yaml",
            "services:\n  queue: { run: [queue] }\n  store: { depends-on: [queue], run: [store] }\n",
        ),
        (
            ".fastgate/resources/other.yaml",
            "services:\n  mail: { run: [mail] }\n",
        ),
        (
            ".fastgate/recipes/site.yaml",
            "run: [make, site]\nreads: [web/in]\nwrites: [out/**]\n",
        ),
    ])
}

#[test]
fn a_file_of_the_config_can_change_the_checks_that_use_it() {
    let loaded = project().loaded();
    for (file, expected) in [
        ("boundaries/web.yaml", Some(&["web.fast", "web.ui"][..])),
        ("boundaries/side.yaml", Some(&["side.ui"])),
        ("boundaries/base.yaml", Some(&["web.fast", "web.ui"])),
        ("boundaries/gone.yaml", Some(&[])),
        ("resources/data.yaml", Some(&["web.ui"])),
        ("resources/other.yaml", Some(&[])),
        ("recipes/site.yaml", Some(&["web.ui"])),
        ("fastgate.yaml", None),
        ("skip.yaml", None),
        ("languages/rust.yaml", None),
        ("local/boundaries/web.yaml", None),
    ] {
        let path = Path::new(".fastgate").join(file);
        let users = loaded.users_of(&path);
        let users: Option<Vec<_>> = users.map(|users| users.into_iter().collect());
        assert_eq!(users.as_deref(), expected, "{file}");
    }
}

#[test]
fn a_value_of_this_run_alone_is_known() {
    let project = project();
    assert!(!project.loaded().is_overridden());
    let set = project.set(&["checks.fail-fast=true"]).expect("it loads");
    assert!(set.is_overridden());
    let mut options = project.options();
    let limit = ("FASTGATE_LIMIT".to_owned(), "5m".to_owned());
    options.env.insert(limit.0, limit.1);
    let loaded = fastgate_workspace::config::load(&options).expect("it loads");
    assert!(loaded.is_overridden());
}

/// A plan that is made holds only while every file of the config says the same, also one that was
/// not there.
#[test]
fn a_loaded_config_is_out_of_date_once_a_file_of_it_changes() {
    for (file, text) in [
        (".fastgate/fastgate.yaml", "checks: { parallel: false }\n"),
        (".fastgate/boundaries/side.yaml", "paths: [other/**]\n"),
        (".fastgate/boundaries/more.yaml", "paths: [more/**]\n"),
        (
            ".fastgate/resources/data.yaml",
            "services:\n  queue: { run: [other] }\n",
        ),
        (
            ".fastgate/recipes/site.yaml",
            "run: [make]\nwrites: [out/**]\n",
        ),
        (".fastignore", "/logs/\n"),
    ] {
        let project = project();
        let loaded = project.loaded();
        let later = Instant::now() + Duration::from_secs(60);
        assert!(loaded.unchanged(later), "{file} is as it was");
        super::write(project.root.path(), &[(file, text)]);
        assert!(!loaded.unchanged(later), "{file}");
    }
}
