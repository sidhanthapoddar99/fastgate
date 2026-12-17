use super::*;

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
    let config = fixture.config.clone();
    fastgate_workspace::config::migrate::write_test_project(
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
