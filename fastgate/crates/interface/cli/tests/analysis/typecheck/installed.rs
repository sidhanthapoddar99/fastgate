//! What mypy loads besides the sources: its plugins, its own installation and the paths that its
//! interpreter adds.

use super::{MYPY, PYTHON, code, fixture, fs, mypy_run_by, write};
use serde_json::Value;
use std::path::Path;

#[test]
fn mypy_refuses_plugin_paths_and_modules_before_they_can_change() {
    for (name, config) in [
        ("mypy.ini", "[mypy]\nplugins = ../shared/plugin.py\n"),
        (
            "pyproject.toml",
            "[tool.mypy]\nplugins = ['shared.plugin']\n",
        ),
    ] {
        let sample = fixture();
        let root = sample.dir.path();
        let plugin = root.join("shared/plugin.py");
        let before = "from mypy.plugin import Plugin\nclass Hook(Plugin):\n    pass\n\ndef plugin(version):\n    return Hook\n";
        fs::write(&plugin, before).unwrap();
        fs::write(root.join("app").join(name), config).unwrap();
        let driver = MYPY.replace(
            "source a",
            "touch ../plugin.loaded\nprintf '# replaced after load\\n' > ../shared/plugin.py\nsource a",
        );
        fs::write(root.join("app/mypy"), driver).unwrap();
        fs::write(root.join("app/pkg/a.py"), "value = 2\n").unwrap();
        let (doc, out) = sample.json(&["typecheck", PYTHON]);
        assert_eq!(code(&out), 3, "{doc}");
        assert!(doc.to_string().contains("mypy plugins"), "{doc}");
        assert!(!root.join(".git/python.calls").exists(), "{doc}");
        assert!(!root.join("plugin.loaded").exists());
        assert_eq!(fs::read_to_string(plugin).unwrap(), before);
    }
}

#[test]
fn a_plugin_added_by_the_version_probe_is_refused_before_the_checker_loads_it() {
    let sample = fixture();
    let root = sample.dir.path();
    fs::write(root.join("app/mypy.ini"), "[mypy]\n").unwrap();
    let tool = MYPY
        .replace(
            "then echo 'mypy",
            "then printf 'plugins = unsafe_to_load\n' >> mypy.ini; echo 'mypy",
        )
        .replace("source a", "touch ../.git/plugin.loaded\nsource a");
    fs::write(root.join("app/mypy"), tool).unwrap();
    fs::write(root.join("app/pkg/a.py"), "value = 2\n").unwrap();

    let (doc, out) = sample.json(&["typecheck", PYTHON]);
    assert_eq!(code(&out), 3, "{doc}");
    let calls = fs::read_to_string(root.join(".git/python.calls")).unwrap();
    assert_eq!(calls.lines().count(), 1, "{calls}");
    assert!(calls.ends_with(" --version\n"), "{calls}");
    assert!(!root.join(".git/plugin.loaded").exists());
}

#[test]
fn an_external_virtualenv_payload_changed_after_the_probe_invalidates_mypy() {
    let sample = fixture();
    let root = sample.dir.path();
    let outside = tempfile::tempdir().unwrap();
    let env = outside.path().join("venv");
    let bin = env.join("bin");
    let library = env.join("lib/python3.14/site-packages/mypy");
    for directory in [&bin, &library] {
        fs::create_dir_all(directory).unwrap();
    }
    write(&env, "pyvenv.cfg", "include-system-site-packages = false\n");
    let installed = library.join("main.py");
    fs::write(&installed, "old checker\n").unwrap();
    let interpreter = bin.join("python");
    crate::common::write_script(&interpreter, "#!/bin/sh\nexec sh \"$@\"\n");
    let tool = bin.join("mypy");
    let driver = MYPY
        .replace(
            "then echo 'mypy",
            &format!(
                "then grep -q old '{}' || exit 9; echo changed > '{}'; echo 'mypy",
                installed.display(),
                installed.display(),
            ),
        )
        .replace("source a", "touch ../.git/checker.ran\nsource a");
    crate::common::write_script(&tool, &format!("#!{}\n{driver}", interpreter.display()));
    let run = mypy_run_by(&format!("'{}'", tool.display()));
    sample.write(".fastgate/languages/python.yaml", &run);
    fs::write(root.join("app/pkg/a.py"), "value = 2\n").unwrap();

    let (doc, out) = sample.json(&["typecheck", PYTHON]);
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("FG9013"), "{doc}");
    assert!(root.join(".git/checker.ran").exists());
    assert_eq!(fs::read_to_string(installed).unwrap(), "changed\n");
}

#[test]
fn an_external_mypy_path_and_literal_pth_import_are_scanned() {
    for source in ["ini", "toml", "pth", "pth-bom", "pth-ambiguous"] {
        let sample = fixture();
        let root = sample.dir.path();
        let outside = tempfile::tempdir().unwrap();
        let stub = outside.path().join("external.pyi");
        fs::write(&stub, "old stub\n").unwrap();
        let driver = MYPY
            .replace(
                "then echo 'mypy",
                &format!("then echo changed > '{}'; echo 'mypy", stub.display()),
            )
            .replace(
                "source a",
                &format!(
                    "grep -q changed '{}' || exit 9\ntouch ../.git/stub.read\nsource a",
                    stub.display()
                ),
            );
        match source {
            "ini" => {
                fs::write(
                    root.join("app/mypy.ini"),
                    format!("[mypy]\nmypy_path = {}\n", outside.path().display()),
                )
                .unwrap();
                fs::write(root.join("app/mypy"), driver).unwrap();
            }
            "toml" => {
                fs::write(
                    root.join("app/pyproject.toml"),
                    format!(
                        "[tool.mypy]\nmypy_path = [{:?}]\n",
                        outside.path().to_str().unwrap()
                    ),
                )
                .unwrap();
                fs::write(root.join("app/mypy"), driver).unwrap();
            }
            _ => {
                let prefix = match source {
                    "pth-bom" => "\u{feff}",
                    "pth-ambiguous" => "# comment or first line\u{2028}",
                    _ => "# path configuration\n",
                };
                pth_fixture(
                    root,
                    "python",
                    &format!("{prefix}{}\n", outside.path().display()),
                    &driver,
                );
            }
        }
        fs::write(root.join("app/pkg/a.py"), "value = 2\n").unwrap();

        let (doc, out) = sample.json(&["typecheck", PYTHON]);
        assert_eq!(code(&out), 3, "{source}: {doc}");
        if source == "pth-ambiguous" {
            assert!(
                doc.to_string().contains("native launch inputs"),
                "{source}: {doc}"
            );
            assert!(!root.join(".git/stub.read").exists(), "{source}: {doc}");
            assert_eq!(fs::read_to_string(&stub).unwrap(), "old stub\n");
        } else {
            assert!(doc.to_string().contains("FG9013"), "{source}: {doc}");
            assert!(root.join(".git/stub.read").exists(), "{source}: {doc}");
        }
    }
}

#[test]
fn a_new_external_user_site_invalidates_the_typecheck() {
    let sample = fixture();
    let root = sample.dir.path();
    let outside = tempfile::tempdir().unwrap();
    let site = outside.path().join("lib/python3.14/site-packages");
    let driver = MYPY
        .replace(
            "then echo 'mypy",
            &format!(
                "then mkdir -p '{0}'; echo '{1}' > '{0}/new.pth'; echo 'mypy",
                site.display(),
                outside.path().display(),
            ),
        )
        .replace(
            "source a",
            &format!(
                "test -f '{}/new.pth' || exit 9\ntouch ../.git/user-site.read\nsource a",
                site.display(),
            ),
        );
    pth_fixture(root, "python3.14", "", &driver);
    fs::write(root.join("app/pkg/a.py"), "value = 2\n").unwrap();

    let out = sample.run_env(
        &["typecheck", PYTHON, "--json"],
        &[("PYTHONUSERBASE", outside.path().to_str().unwrap())],
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(code(&out), 3, "{doc}");
    assert!(doc.to_string().contains("FG9013"), "{doc}");
    assert!(root.join(".git/user-site.read").exists(), "{doc}");
}

fn pth_fixture(root: &Path, interpreter: &str, pth: &str, driver: &str) {
    let env = root.join("app/.venv");
    let bin = env.join("bin");
    let site = env.join("lib/python3.14/site-packages");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&site).unwrap();
    write(&env, "pyvenv.cfg", "include-system-site-packages = false\n");
    fs::write(site.join("external.pth"), pth).unwrap();
    let python = bin.join(interpreter);
    crate::common::write_script(&python, "#!/bin/sh\nexec sh \"$@\"\n");
    let mypy = bin.join("mypy");
    crate::common::write_script(&mypy, &format!("#!{}\n{driver}", python.display()));
    let run = mypy_run_by("./.venv/bin/mypy");
    write(root, ".fastgate/languages/python.yaml", &run);
    write(root, ".git/info/exclude", ".fastgate-settings/\n.venv/\n");
}
