//! A script that the command names counts also in a folder that Git ignores. No watch runs in these
//! tests, so they look the way a host without one does.

use super::*;

/// A checkout with an `app`, beside a `build` folder that Git ignores. `configure` writes its
/// config, which has the one check `name`.
fn checkout(name: &str, configure: impl FnOnce(&Path)) -> Checkout {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    for folder in ["app", "build/made", "build/suite"] {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    configure(&root);
    for (path, text) in [
        (".gitignore", "/build/\n"),
        ("app/make.sh", "exit 0\n"),
        ("build/made/t.sh", "exit 0\n"),
        ("build/suite/t.sh", "exit 0\n"),
        ("build/suite/other.sh", "exit 0\n"),
    ] {
        fs::write(root.join(path), text).unwrap();
    }
    super::super::tests::committed_checkout(&root);
    let loaded = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
    Checkout {
        names: vec![name.to_owned()],
        home: Home::fixture(dir.path().join("home")),
        project: ProjectId::from_git_common_dir(&loaded.root.join(".git")),
        env: stub_cargo_env(dir.path()),
        loaded,
        dir,
    }
}

/// The command `app.t` with these lines of its own.
fn custom(lines: &str) -> Checkout {
    let app = format!(
        "paths: ['app/**', .gitignore]\ncustom:\n  t:\n    type: test\n    reads: []\n    {lines}\n"
    );
    let files = [("boundaries/app.yaml", &*app)];
    checkout("app.t", |root| test_project::write(root, &files))
}

/// Whether the check of `checkout` reuses the pass it stored before `path` changed.
fn reuses_after(checkout: &Checkout, path: &str) -> bool {
    let decides = |name: &str| {
        let languages = Languages::new();
        let dir = checkout.claim(name);
        let mut run = checkout.run(&checkout.home, &dir, &languages);
        let asked = checkout.asked(&checkout.names);
        !run.decide_all(&asked).reused.is_empty()
    };
    checkout.prime(&checkout.names);
    assert!(decides("same"), "nothing changed");
    checkout.write(path, "exit 1\n");
    decides("changed")
}

const SCRIPT: &str = "build/suite/t.sh";
const OTHER: &str = "build/suite/other.sh";

#[test]
fn a_script_the_command_names_in_an_ignored_folder_counts() {
    for lines in [
        "run: [sh, build/suite/t.sh]",
        "run: [sh, t.sh]\n    root: build/suite",
        "run: [env, A=1, sh, ./build/suite/t.sh]",
    ] {
        assert!(!reuses_after(&custom(lines), SCRIPT), "{lines}");
        assert!(reuses_after(&custom(lines), OTHER), "{lines}");
    }
}
