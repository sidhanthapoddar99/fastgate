//! A script that the command names counts also in a folder that Git ignores. No watch runs in these
//! tests, so they look the way a host without one does.

use super::*;

/// One command target `t` over `app`, beside a `build` folder that Git ignores.
fn checkout(target: &str) -> Checkout {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    for folder in ["app", "build/made", "build/suite"] {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    let config = format!(
        "[boundary.app]\npaths = ['app/**', 'fastgate.toml', '.gitignore']\n\
         [target.t]\nboundary = 'app'\nrunner = 'command'\n{target}\n\
         [step.make]\ncommand = ['sh', 'app/make.sh']\ninputs = ['app/make.sh']\n\
         outputs = ['build/made']\n"
    );
    fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), config)
        .unwrap();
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
        names: vec!["t".into()],
        home: Home::fixture(dir.path().join("home")),
        project: ProjectId::from_git_common_dir(&loaded.root.join(".git")),
        env: stub_cargo_env(dir.path()),
        loaded,
        dir,
    }
}

/// Whether `t` reuses the pass it stored before `path` changed.
fn reuses_after(target: &str, path: &str) -> bool {
    let checkout = checkout(target);
    let decides = |name: &str| {
        let languages = Languages::new();
        let dir = checkout.claim(name);
        let mut run = checkout.run(&checkout.home, &dir, &languages);
        let asked = checkout.asked(&checkout.names);
        run.decide_all(&asked).reused.contains_key("t")
    };
    checkout.prime(&checkout.names);
    assert!(decides("same"), "{target}: nothing changed");
    checkout.write(path, "exit 1\n");
    decides("changed")
}

#[test]
fn a_script_the_command_names_in_an_ignored_folder_counts() {
    for target in [
        "command = ['sh', 'build/suite/t.sh']",
        "command = ['sh', 't.sh']\ncwd = 'build/suite'",
        "command = ['env', 'A=1', 'sh', './build/suite/t.sh']",
        "command = ['sh', 'build/suite/t.sh']\nneeds = ['make']",
    ] {
        assert!(!reuses_after(target, "build/suite/t.sh"), "{target}");
        assert!(reuses_after(target, "build/suite/other.sh"), "{target}");
    }
}

#[test]
fn a_script_that_a_step_makes_is_known_by_what_the_step_reads() {
    let target = "command = ['sh', 'build/made/t.sh']\nneeds = ['make']";
    assert!(reuses_after(target, "build/made/t.sh"));
    assert!(!reuses_after(target, "app/make.sh"));
}
