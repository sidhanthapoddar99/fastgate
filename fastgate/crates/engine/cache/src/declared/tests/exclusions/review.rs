use super::*;
#[cfg(target_os = "linux")]
use std::os::unix::fs::symlink;

fn assert_edit_misses(fixture: &Fixture, path: &str, after: &str) {
    prime_run(fixture);
    write(fixture, path, after);
    assert!(
        matches!(
            fixture.lookup_inputs(&fixture.run_inputs().unwrap()),
            Lookup::Miss(_)
        ),
        "a change to {path} reused the old pass"
    );
}

#[test]
fn a_nested_repository_cannot_supply_a_partial_pass_under_the_outer_ignore() {
    let fixture = owned_tree("", "", "");
    let root = &fixture.project.root;
    write(&fixture, ".git/info/exclude", "build/\n");
    let source = "app/sub/build/rules.ts";
    write(&fixture, source, "export const pass = true;");
    let nested = root.join("app/sub");
    git(&nested, &["init", "-q"]);
    git(&nested, &["add", "build/rules.ts"]);
    assert_nested_refusal(&fixture);
}

#[test]
fn a_submodule_gitfile_refuses_a_glob_prefix_inside_the_nested_repository() {
    let fixture = owned_tree(
        "",
        "",
        "\n[[rule]]\npaths = [\"app/sub/src/**\"]\nowner = \"t\"\n",
    );
    let module = tempfile::tempdir().unwrap();
    fs::create_dir_all(module.path().join("src/build")).unwrap();
    fs::write(module.path().join("src/build/rules.ts"), "before").unwrap();
    git(module.path(), &["init", "-q"]);
    git(module.path(), &["add", "src/build/rules.ts"]);
    git(
        module.path(),
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
            "commit",
            "-qm",
            "submodule fixture",
        ],
    );
    write(&fixture, ".git/info/exclude", "build/\n");
    git(
        &fixture.project.root,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            module.path().to_str().unwrap(),
            "app/sub",
        ],
    );
    assert!(fixture.project.root.join("app/sub/.git").is_file());
    assert_nested_refusal(&fixture);
}

fn assert_nested_refusal(fixture: &Fixture) {
    let why = fixture
        .run_inputs()
        .expect_err("a nested repository was keyed");
    assert!(why.0.contains("nested Git repository"), "{why:?}");
}

#[test]
fn neon_ignored_build_ancestor_contains_the_command_working_directory() {
    let mut fixture = owned_tree("", "", "");
    let script = "app/build/suite/test.sh";
    write(&fixture, script, "exit 0");
    let config = fs::read_to_string(&fixture.project.file).unwrap();
    fs::write(
        &fixture.project.file,
        config.replacen(
            "cache-inputs = \"declared\"",
            "cache-inputs = \"declared\"\ncwd = \"app/build/suite\"",
            1,
        ),
    )
    .unwrap();
    fixture.project = load(&LoadOptions::files_only(Find::Upward(
        fixture.project.root.clone(),
    )))
    .unwrap();
    assert_edit_misses(&fixture, script, "exit 1");
}

// Keys a dependency store, which only the Linux store scan certifies; elsewhere a keyed scan refuses.
#[cfg(target_os = "linux")]
#[test]
fn neon_npm_shrinkwrap_takes_precedence_over_package_lock() {
    let fixture = owned_tree("", "", "");
    write(&fixture, "app/node_modules/library/index.js", "installed");
    write(&fixture, "npm-shrinkwrap.json", "{}");
    write(&fixture, "package-lock.json", "{}");
    write(
        &fixture,
        ".git/info/exclude",
        "/app/\n/npm-shrinkwrap.json\n/package-lock.json\n",
    );
    assert_edit_misses(&fixture, "npm-shrinkwrap.json", "{\"lockfileVersion\":3}");
    prime_run(&fixture);
    write(&fixture, "package-lock.json", "{\"lockfileVersion\":3}");
    assert!(matches!(
        fixture.lookup_inputs(&fixture.run_inputs().unwrap()),
        Lookup::Hit(_)
    ));
}

// Keys a dependency store, which only the Linux store scan certifies; elsewhere a keyed scan refuses.
#[cfg(target_os = "linux")]
#[test]
fn neon_python_follows_requirement_and_constraint_includes() {
    let fixture = owned_tree("", "", "");
    write(
        &fixture,
        ".git/info/exclude",
        "/app/\n/requirements/\n/constraints.txt\n",
    );
    write(&fixture, "app/.venv/lib/value.py", "installed");
    write(
        &fixture,
        "requirements.txt",
        "-r requirements/base.txt\n-c constraints.txt\n",
    );
    write(&fixture, "requirements/base.txt", "requests==2.31.0\n");
    write(&fixture, "constraints.txt", "requests==2.31.0\n");
    assert_edit_misses(&fixture, "requirements/base.txt", "requests==2.32.0\n");
    assert_edit_misses(&fixture, "constraints.txt", "requests==2.32.0\n");
}

// Keys a dependency store, which only the Linux store scan certifies; elsewhere a keyed scan refuses.
#[cfg(target_os = "linux")]
#[test]
fn neon_python_keys_pyproject_instead_of_unrelated_docs_requirements() {
    let fixture = owned_tree("", "", "");
    write(
        &fixture,
        ".git/info/exclude",
        "/app/\n/pyproject.toml\n/requirements-docs.txt\n",
    );
    write(&fixture, "app/.venv/lib/value.py", "installed");
    write(&fixture, "requirements-docs.txt", "sphinx==8.0.0");
    write(
        &fixture,
        "pyproject.toml",
        "[project]\ndependencies = [\"requests==2.31.0\"]\n",
    );
    assert_edit_misses(
        &fixture,
        "pyproject.toml",
        "[project]\ndependencies = [\"requests==2.32.0\"]\n",
    );
    assert!(!has(
        &fixture.run_inputs().unwrap(),
        "requirements-docs.txt"
    ));
}

#[test]
fn neon_tox_and_nox_follow_their_installed_bytes_even_with_a_uv_lock() {
    let fixture = owned_tree("", "", "");
    write(&fixture, "uv.lock", "version = 1");
    for store in [".tox", ".nox"] {
        let path = format!("app/{store}/lib/value.py");
        write(&fixture, &path, "pass");
        assert_edit_misses(&fixture, &path, "raise ValueError");
    }
}

// Keys a dependency store, which only the Linux store scan certifies; elsewhere a keyed scan refuses.
#[cfg(target_os = "linux")]
#[test]
fn neon_binary_bun_and_pipenv_locks_cover_their_store() {
    for (store, lock) in [("node_modules", "bun.lockb"), (".venv", "Pipfile.lock")] {
        let fixture = owned_tree("", "", "");
        write(&fixture, &format!("app/{store}/lib/input"), "installed");
        write(&fixture, lock, "old lock");
        assert_edit_misses(&fixture, lock, "new lock");
    }
}

// Keys a dependency store, which only the Linux store scan certifies; elsewhere a keyed scan refuses.
#[cfg(target_os = "linux")]
#[test]
fn neon_a_skipped_store_refuses_external_links_at_its_root_and_package_levels() {
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("index.js"), "outside").unwrap();
    for path in [
        "app/node_modules",
        "app/node_modules/pkg",
        "app/node_modules/@scope/pkg",
    ] {
        let fixture = owned_tree("", "", "");
        write(&fixture, "bun.lock", "locked");
        let link = fixture.project.root.join(path);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        symlink(outside.path(), link).unwrap();
        assert!(
            matches!(fixture.run_inputs(), Err(error) if error.0.contains(path)),
            "an outside package escaped the key at {path}"
        );
    }
}

// Keys a dependency store, which only the Linux store scan certifies; elsewhere a keyed scan refuses.
#[cfg(target_os = "linux")]
#[test]
fn an_internal_link_keys_its_destination_without_a_read_glob() {
    let fixture = owned_tree("", "", "");
    write(&fixture, "bun.lock", "locked");
    write(&fixture, "dependency/source.js", "installed");
    symlink(
        "../dependency",
        fixture.project.root.join("app/node_modules"),
    )
    .unwrap();
    assert_edit_misses(&fixture, "dependency/source.js", "changed");
}

// Keys a dependency store, which only the Linux store scan certifies; elsewhere a keyed scan refuses.
#[cfg(target_os = "linux")]
#[test]
fn an_internal_link_retarget_misses_even_when_both_packages_are_keyed() {
    let fixture = owned_tree("", "\"dependency/**\"", "");
    write(&fixture, "bun.lock", "locked");
    write(&fixture, "dependency/first/index.js", "first");
    write(&fixture, "dependency/second/index.js", "second");
    let link = "app/node_modules/pkg";
    write(&fixture, "app/node_modules/placeholder", "");
    let path = fixture.project.root.join(link);
    symlink("../../dependency/first", &path).unwrap();
    prime_run(&fixture);
    fs::remove_file(&path).unwrap();
    symlink("../../dependency/second", &path).unwrap();
    assert!(matches!(
        fixture.lookup_inputs(&fixture.run_inputs().unwrap()),
        Lookup::Miss(_)
    ));
}

#[test]
fn the_new_defaults_require_git_ignore_and_the_removed_names_stay_walked() {
    let fixture = owned_tree("", "", "");
    write(&fixture, ".git/info/exclude", "/app/ignored/\n");
    let names = [".nx", ".angular", ".output", "_build"];
    for name in names {
        write(
            &fixture,
            &format!("app/ignored/{name}/entry"),
            "skip when ignored",
        );
        write(
            &fixture,
            &format!("app/source/{name}/entry"),
            "keep otherwise",
        );
    }
    for name in [".tox", ".nox", "bower_components"] {
        write(
            &fixture,
            &format!("app/ignored/{name}/entry"),
            "always keep",
        );
    }
    let inputs = fixture.run_inputs().unwrap();
    for name in names {
        assert!(
            !has(&inputs, &format!("app/ignored/{name}/entry")),
            "{name}"
        );
        assert!(has(&inputs, &format!("app/source/{name}/entry")), "{name}");
    }
    for name in [".tox", ".nox", "bower_components"] {
        assert!(has(&inputs, &format!("app/ignored/{name}/entry")), "{name}");
    }
}
