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

// Keys a dependency store, which only the Linux store scan certifies; elsewhere a keyed scan refuses.
#[cfg(target_os = "linux")]
#[test]
fn the_nearest_lockfile_invalidates_a_run_with_a_skipped_dependency_store() {
    let fixture = owned_tree("", "", "");
    let package = "app/node_modules/library/index.js";
    write(&fixture, package, "before");
    write(&fixture, "bun.lock", "before");
    write(&fixture, ".git/info/exclude", "/app/\n/bun.lock\n");
    prime_run(&fixture);

    write(&fixture, "bun.lock", "the lockfile changed");
    assert!(matches!(
        fixture.lookup_inputs(&fixture.run_inputs().unwrap()),
        Lookup::Miss(_)
    ));
    prime_run(&fixture);
    write(&fixture, package, "only the installed bytes changed");
    assert!(matches!(
        fixture.lookup_inputs(&fixture.run_inputs().unwrap()),
        Lookup::Hit(_)
    ));
    fs::remove_dir_all(fixture.project.root.join("app/node_modules")).unwrap();
    assert!(matches!(
        fixture.lookup_inputs(&fixture.run_inputs().unwrap()),
        Lookup::Miss(_)
    ));
}

// Keys a dependency store, which only the Linux store scan certifies; elsewhere a keyed scan refuses.
#[cfg(target_os = "linux")]
#[test]
fn an_ignored_dependency_store_with_no_lockfile_refuses_reuse() {
    let fixture = owned_tree("", "", "");
    write(&fixture, "app/node_modules/library/index.js", "before");
    let error = match fixture.run_inputs() {
        Err(error) => error.0,
        Ok(_) => panic!("a store with no covering lockfile supplied cache inputs"),
    };
    assert!(error.contains("app/node_modules"), "{error}");
    assert!(error.contains("lockfile"), "{error}");
}

/// Off Linux no store scan can certify a key, so a run that would key a dependency store refuses
/// reuse rather than key it without its store.
#[cfg(not(target_os = "linux"))]
#[test]
fn a_dependency_store_refuses_reuse_where_no_scan_certifies_a_key() {
    let fixture = owned_tree("", "", "");
    write(&fixture, "app/node_modules/library/index.js", "before");
    let error = match fixture.run_inputs() {
        Err(error) => error.0,
        Ok(_) => panic!("a store no scan certifies supplied cache inputs"),
    };
    assert!(error.contains("cannot certify a cache key"), "{error}");
}

// Keys a dependency store, which only the Linux store scan certifies; elsewhere a keyed scan refuses.
#[cfg(target_os = "linux")]
#[cfg(unix)]
#[test]
fn git_ignored_dependency_directory_links_require_keyed_sources() {
    let fixture = owned_tree("", "\"dependency/**\"", "");
    write(&fixture, "bun.lock", "locked");
    write(&fixture, "dependency/source.js", "installed");
    std::os::unix::fs::symlink(
        "../dependency",
        fixture.project.root.join("app/node_modules"),
    )
    .unwrap();

    prime_run(&fixture);
    let inputs = fixture.run_inputs().unwrap();
    assert!(has(&inputs, "bun.lock"));
    assert!(
        inputs
            .iter()
            .any(|stamp| { stamp.key() == (Path::new("app/node_modules"), InputKind::Metadata) })
    );
    assert!(has(&inputs, "dependency/source.js"));
    write(&fixture, "dependency/source.js", "changed");
    assert!(matches!(
        fixture.lookup_inputs(&fixture.run_inputs().unwrap()),
        Lookup::Miss(_)
    ));
}

// Keys a dependency store, which only the Linux store scan certifies; elsewhere a keyed scan refuses.
#[cfg(target_os = "linux")]
#[test]
fn a_read_can_key_a_file_inside_an_ignored_dependency_store() {
    let fixture = owned_tree("", "\"app/node_modules/read.*\"", "");
    write(&fixture, "bun.lock", "locked");
    write(&fixture, "app/node_modules/read.js", "read");
    write(&fixture, "app/node_modules/other.js", "other");
    let inputs = fixture.run_inputs().unwrap();
    assert!(has(&inputs, "app/node_modules/read.js"));
    assert!(!has(&inputs, "app/node_modules/other.js"));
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

// Keys a dependency store, which only the Linux store scan certifies; elsewhere a keyed scan refuses.
#[cfg(target_os = "linux")]
#[test]
fn an_independent_package_cannot_borrow_an_ancestor_lockfile() {
    let fixture = owned_tree("", "", "");
    write(&fixture, "bun.lock", "the outer project's lock");
    write(&fixture, "app/package.json", "{\"name\":\"independent\"}");
    write(
        &fixture,
        "app/node_modules/library/index.js",
        "inner project",
    );
    let error = match fixture.run_inputs() {
        Err(error) => error.0,
        Ok(_) => panic!("the outer lockfile was treated as covering the inner store"),
    };
    assert!(error.contains("app/node_modules"), "{error}");
    assert!(error.contains("lockfile"), "{error}");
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
fn custom_names_are_skipped_only_when_git_ignores_the_folder_itself() {
    let fixture = owned_tree("", "", "\n[cache]\nexclude = [\"generated\"]\n");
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
    assert!(has(&inputs, "app/unignored/generated/data.js"));
}
