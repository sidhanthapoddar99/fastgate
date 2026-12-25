//! The checkout of the tests whose subject only the old config has: a `[step]` and the resources of
//! a boundary.

use super::*;

impl Checkout {
    /// As [`Checkout::new`], with targets that have the names of their packages. Each reads `read`.
    pub(super) fn of_targets(names: &[&str], read: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("repo");
        fs::create_dir(&root).unwrap();
        let mut config = String::new();
        for name in names {
            config.push_str(&format!(
                "[boundary.{name}-src]\npaths = ['**/*.rs', 'Cargo.toml']\n\
                 [target.{name}]\nboundary = '{name}-src'\nrunner = \"rust\"\npackages = [\"{name}\"]\n\
                 cache-inputs = \"declared\"\nreads = [\"{read}\"]\n\n"
            ));
            fs::create_dir(root.join(name)).unwrap();
            fs::write(root.join(name).join("lib.rs"), format!("// {name}\n")).unwrap();
        }
        fs::write(root.join(read), "before\n").unwrap();
        fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), config)
            .unwrap();
        fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
        committed_checkout(&root);
        let loaded = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
        Self {
            names: names.iter().map(|name| (*name).to_owned()).collect(),
            home: Home::fixture(dir.path().join("home")),
            project: ProjectId::from_git_common_dir(&loaded.root.join(".git")),
            env: stub_cargo_env(dir.path()),
            loaded,
            dir,
        }
    }
}
