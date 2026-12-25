//! The files of a project whose checks use services, and a home of a test's own.
use fastgate_workspace::config::{Find, LoadOptions, Loaded, load, test_project};
use std::fs;
use std::path::Path;

/// A service that ends with the run, so all checks of the run use one.
pub(super) const WATCHED: &str =
    "run: [{ run: ['true'], background: true }], ready: ['true'], reads: []";

pub(super) const RUST: Kind = Kind {
    head: "language: rust\nlint: false\nformat: false\ntypecheck: false\ntest:\n",
    check: "packages: [api], programs: [lib]",
};
pub(super) const PYTEST: Kind = Kind {
    head: "language: python\nlint: false\nformat: false\ntypecheck: false\ntest:\n",
    check: "files: [test_api.py]",
};
pub(super) const COMMAND: Kind = Kind {
    head: "custom:\n",
    check: "type: test, run: ['true'], reads: []",
};

/// What the checks of the boundary `api` run.
#[derive(Clone, Copy)]
pub(super) struct Kind {
    head: &'static str,
    check: &'static str,
}

/// The project in `root` on a machine that gives each service `memory`. It has the file `store` of
/// these `services`, and each of `checks` with the services that it uses.
pub(super) fn project(
    root: &Path,
    memory: &str,
    services: &[(&str, &str)],
    (kind, checks): (Kind, &[(&str, &[&str])]),
) -> Loaded {
    let services: String = services
        .iter()
        .map(|(name, service)| format!("  {name}: {{ {service} }}\n"))
        .collect();
    let checks: String = checks
        .iter()
        .map(|(name, uses)| {
            let uses: Vec<_> = uses.iter().map(|one| format!("store.{one}")).collect();
            let uses = uses.join(", ");
            format!("  {name}: {{ {}, resources: [{uses}] }}\n", kind.check)
        })
        .collect();
    test_project::write(
        root,
        &[
            ("resources/store.yaml", &format!("services:\n{services}")),
            (
                "boundaries/api.yaml",
                &format!("paths: ['**']\n{}{checks}", kind.head),
            ),
        ],
    );
    fs::write(root.join("test_api.py"), "").unwrap();
    fastgate_base::test_git::git(root, &["init", "-q"]);
    let home = root.join("home");
    fs::create_dir_all(&home).unwrap();
    let machine = format!("resources: {{ container-memory: {memory} }}\n");
    fs::write(home.join("fastgate.yaml"), machine).unwrap();
    read(root)
}

/// The project in `root` as it stands there.
pub(super) fn read(root: &Path) -> Loaded {
    let mut options = LoadOptions::files_only(Find::Upward(root.to_owned()));
    options.home = Some(root.join("home"));
    load(&options).unwrap()
}

#[cfg(all(test, target_os = "linux"))]
pub(super) mod linux {
    /// A service that stays on for later runs.
    pub(in super::super) const KEPT: &str =
        "run: ['true'], ready: ['true'], cleanup: ['true'], reads: []";

    /// Whether this process has a fastgate home and a queue of its own, which the name of a kept
    /// service comes from. In any other process it runs the test `name` once more in one that has.
    pub(in super::super) fn in_its_own_home(name: &str) -> bool {
        use fastgate_base::env::{HOME_ENV, PRIVATE_QUEUE_ENV};
        if fastgate_queue::Store::uses_private_fixture() {
            fastgate_store::Home::open(&fastgate_store::locate().unwrap()).unwrap();
            return true;
        }
        let own = tempfile::tempdir().unwrap();
        let name = format!("commands::resources::funding::tests::{name}");
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &name, "--nocapture"])
            .env(PRIVATE_QUEUE_ENV, own.path())
            .env(HOME_ENV, own.path().join("home"))
            .status();
        assert!(status.unwrap().success());
        false
    }
}
