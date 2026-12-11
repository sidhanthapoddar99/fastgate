use super::*;
#[cfg(target_os = "linux")]
use std::os::unix::fs::symlink;

// Keys a dependency store, which only the Linux store scan certifies; elsewhere a keyed scan refuses.
#[cfg(target_os = "linux")]
#[test]
fn neon_final_pip_installs_do_not_depend_on_the_neighbouring_uv_lock() {
    let fixture = owned_tree("", "", "");
    write(
        &fixture,
        ".git/info/exclude",
        "/app/\n/requirements*\n/constraints.txt\n/pyproject.toml\n",
    );
    write(
        &fixture,
        "app/.venv/lib/python3.12/site-packages/ext.py",
        "installed from pip",
    );
    write(&fixture, "uv.lock", "version = 1");
    write(&fixture, "poetry.lock", "old");
    write(&fixture, "Pipfile.lock", "old");
    write(
        &fixture,
        "requirements.txt",
        "-r requirements/base.txt\n-c constraints.txt\n",
    );
    write(&fixture, "requirements/base.txt", "requests==2.31.0\n");
    write(&fixture, "constraints.txt", "requests==2.31.0\n");
    write(&fixture, "pyproject.toml", "[project]\nname = 'example'\n");
    for path in [
        "requirements/base.txt",
        "constraints.txt",
        "requirements.txt",
        "pyproject.toml",
        "uv.lock",
        "poetry.lock",
        "Pipfile.lock",
    ] {
        prime_run(&fixture);
        let old = fs::read_to_string(fixture.project.root.join(path)).unwrap();
        write(&fixture, path, &format!("{old}\n# changed\n"));
        assert!(
            matches!(
                fixture.lookup_inputs(&fixture.run_inputs().unwrap()),
                Lookup::Miss(_)
            ),
            "a change to {path} reused the old pass"
        );
    }
}

// Keys a dependency store, which only the Linux store scan certifies; elsewhere a keyed scan refuses.
#[cfg(target_os = "linux")]
#[test]
fn a_transient_store_root_link_blocks_publication_without_changing_cache_stamps() {
    let fixture = owned_tree("", "", "");
    write(&fixture, "bun.lock", "locked");
    write(&fixture, "app/node_modules/pkg/index.js", "installed");
    let store = fixture.project.root.join("app/node_modules");
    fs::File::open(&store)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH))
        .unwrap();
    let before = fixture.run_input_snapshot().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let link = store.join("temporary");
    symlink(outside.path(), &link).unwrap();
    fs::remove_file(link).unwrap();
    let after = fixture.run_input_snapshot().unwrap();
    assert_eq!(before.stamps(), after.stamps());
    let error = before.verify_unchanged(&after).unwrap_err();
    assert!(error.0.contains("app/node_modules"), "{error:?}");
}

// Keys a dependency store, which only the Linux store scan certifies; elsewhere a keyed scan refuses.
#[cfg(target_os = "linux")]
#[test]
fn a_skipped_venv_keys_the_external_interpreter_bytes() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = owned_tree("", "", "");
    let outside = tempfile::tempdir().unwrap();
    let interpreter = outside.path().join("python3.12");
    fs::write(&interpreter, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&interpreter, fs::Permissions::from_mode(0o755)).unwrap();
    write(&fixture, "requirements.txt", "requests==2.31.0");
    let bin = fixture.project.root.join("app/.venv/bin");
    fs::create_dir_all(&bin).unwrap();
    symlink(&interpreter, bin.join("python3.12")).unwrap();
    symlink("python3.12", bin.join("python")).unwrap();
    let before = fixture.run_inputs().unwrap();
    assert!(
        before
            .iter()
            .any(|stamp| stamp.key() == (&*interpreter, InputKind::NativeContent))
    );
    prime_run(&fixture);
    fs::write(&interpreter, "#!/bin/sh\nexit 1\n").unwrap();
    assert!(matches!(
        fixture.lookup_inputs(&fixture.run_inputs().unwrap()),
        Lookup::Miss(_)
    ));
}

// Keys a dependency store, which only the Linux store scan certifies; elsewhere a keyed scan refuses.
#[cfg(target_os = "linux")]
#[test]
fn neon_final_deep_store_links_cannot_hide_outside_packages() {
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("index.js"), "outside").unwrap();
    for link in [
        "app/node_modules/pkg/node_modules/ext",
        "app/node_modules/@scope/pkg/node_modules/ext",
        "app/node_modules/.pnpm/pkg@1.0.0/node_modules/ext",
        "app/node_modules/.bin/tool",
        "app/.venv/lib/python3.12/site-packages/ext",
    ] {
        let fixture = owned_tree("", "", "");
        write(&fixture, "pnpm-lock.yaml", "locked");
        write(&fixture, "requirements.txt", "requests==2.31.0");
        let path = fixture.project.root.join(link);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        symlink(outside.path(), &path).unwrap();
        assert!(
            matches!(fixture.run_inputs(), Err(reason) if reason.0.contains(link)),
            "outside link {link} escaped the key"
        );
    }
}

#[test]
fn neon_final_git_ignored_tool_dependency_inputs_still_invalidate() {
    let fixture = owned_tree("", "", "");
    for relative in [
        "app/.pixi/envs/default/lib/library.py",
        "app/.yarn/cache/pkg.zip",
        "app/.dart_tool/package_config.json",
        "app/.terraform/modules/service/main.tf",
    ] {
        write(&fixture, relative, "before");
        prime_run(&fixture);
        write(&fixture, relative, "after");
        assert!(
            matches!(
                fixture.lookup_inputs(&fixture.run_inputs().unwrap()),
                Lookup::Miss(_)
            ),
            "a change to {relative} reused the old pass"
        );
    }
}
