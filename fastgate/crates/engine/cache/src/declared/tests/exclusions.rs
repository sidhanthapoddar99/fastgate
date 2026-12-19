use super::*;
#[cfg(unix)]
mod final_review;
#[cfg(unix)]
mod review;

fn write(fixture: &Fixture, relative: &str, content: &str) {
    let path = fixture.project.root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn has(inputs: &[InputStamp], path: &str) -> bool {
    inputs.iter().any(|stamp| stamp.key().0 == Path::new(path))
}

#[test]
fn a_tracked_build_directory_is_keyed_beside_an_ignored_build_directory() {
    let fixture = owned_tree("", "", "");
    let source = "app/source/build/rules.ts";
    let output = "app/generated/build/result.txt";
    write(&fixture, source, "before");
    git(&fixture.project.root, &["add", "-f", "--", source]);
    write(&fixture, output, "before");
    prime_run(&fixture);

    write(&fixture, output, "only the output changed");
    assert!(matches!(
        fixture.lookup_inputs(&fixture.run_inputs().unwrap()),
        Lookup::Hit(_)
    ));
    write(&fixture, source, "the tracked source changed");
    assert!(matches!(
        fixture.lookup_inputs(&fixture.run_inputs().unwrap()),
        Lookup::Miss(_)
    ));
}

/// A lockfile beside a store does not prove what is installed, so no kind of store gives a key,
/// whichever way ignored folders are left out. The key comes back once the store is gone.
#[test]
fn every_ignored_dependency_store_refuses_the_key() {
    for git_ignore in [false, true] {
        let mut fixture = owned_tree("", "", "");
        let config = fixture.config.clone();
        let setting = format!("git-ignore = {git_ignore}");
        let config = config.replace("git-ignore = false", &setting);
        fastgate_workspace::config::migrate::write_test_project(&fixture.project.file, config)
            .unwrap();
        let root = fixture.project.root.clone();
        fixture.project = load(&LoadOptions::files_only(Find::Upward(root.clone()))).unwrap();
        write(&fixture, ".git/info/exclude", "node_modules\n.venv\nvenv\n");
        write(&fixture, "bun.lock", "locked");
        write(&fixture, "dependency/index.js", "linked");
        for name in ["node_modules", ".venv", "venv", "package/node_modules"] {
            let refused = |shape: &str| {
                let why = fixture.run_inputs().unwrap_err().0;
                assert_eq!(why, UNPROVEN, "{name}: {shape}, {setting}");
            };
            let store = root.join("app").join(name);
            write(&fixture, &format!("app/{name}/library/index.js"), "");
            refused("folder");
            fs::remove_dir_all(&store).unwrap();
            #[cfg(unix)]
            for target in [root.join("dependency"), "/usr".into(), "missing".into()] {
                std::os::unix::fs::symlink(&target, &store).unwrap();
                refused(&format!("link to {target:?}"));
                fs::remove_file(&store).unwrap();
            }
            fixture.run_inputs().unwrap();
        }
    }
}

#[test]
fn an_owner_glob_can_name_an_ignored_folder_inside_its_pattern() {
    let fixture = owned_tree(
        "",
        "",
        "\n[[rule]]\npaths = [\"app/*/build/source.*\"]\nowner = \"t\"\n",
    );
    write(&fixture, "app/package/build/source.js", "source");
    write(&fixture, "app/package/build/output.js", "output");
    let inputs = fixture.run_inputs().unwrap();
    assert!(has(&inputs, "app/package/build/source.js"));
    assert!(!has(&inputs, "app/package/build/output.js"));
}

#[test]
fn an_owner_glob_can_name_an_ignored_folder_in_an_alternative() {
    let fixture = owned_tree(
        "",
        "",
        "\n[[rule]]\npaths = [\"app/{build,src}/source.*\"]\nowner = \"t\"\n",
    );
    write(&fixture, "app/build/source.js", "source");
    write(&fixture, "app/build/output.js", "output");
    let inputs = fixture.run_inputs().unwrap();
    assert!(has(&inputs, "app/build/source.js"));
    assert!(!has(&inputs, "app/build/output.js"));
}

#[test]
fn disabling_defaults_restores_the_walk_of_ignored_folders() {
    let fixture = owned_tree("", "", "\n[cache]\ndefault-excludes = false\n");
    write(&fixture, "app/build/output.js", "output");
    write(&fixture, "app/node_modules/library/index.js", "installed");
    let inputs = fixture.run_inputs().unwrap();
    assert!(has(&inputs, "app/build/output.js"));
    assert!(has(&inputs, "app/node_modules/library/index.js"));
}

#[test]
fn a_fastignore_name_skips_folders_whatever_git_ignores() {
    let mut fixture = owned_tree("", "", "");
    ignore(&mut fixture, ".fastignore", "generated/");
    write(
        &fixture,
        ".git/info/exclude",
        "/app/ignored/generated/\n/app/unignored/generated/*\n",
    );
    write(&fixture, "app/ignored/generated/data.js", "ignored");
    write(
        &fixture,
        "app/unignored/generated/data.js",
        "unignored folder",
    );
    let inputs = fixture.run_inputs().unwrap();
    assert!(!has(&inputs, "app/ignored/generated/data.js"));
    assert!(!has(&inputs, "app/unignored/generated/data.js"));
}
