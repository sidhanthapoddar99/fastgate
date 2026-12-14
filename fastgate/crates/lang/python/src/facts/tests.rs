use super::*;
use std::fs;

/// A checkout with an environment of its own, as uv makes it.
struct Checkout(tempfile::TempDir);

impl Checkout {
    fn new() -> Self {
        let checkout = Self(tempfile::tempdir().expect("a folder"));
        let root = checkout.root().display().to_string();
        checkout.write(".venv/bin/python", "a program");
        checkout.write(
            ".venv/pyvenv.cfg",
            "home = /usr/bin\ninclude-system-site-packages = false\n",
        );
        checkout.write(
            &site("pytest-9.1.1.dist-info/RECORD"),
            "pytest/__init__.py,sha256=aa,1\n../../../bin/pytest,sha256=bb,2\n",
        );
        checkout.write(
            &site("own-1.0.dist-info/RECORD"),
            "_own.pth,sha256=cc,3\nown-1.0.dist-info/METADATA,sha256=dd,4\n",
        );
        let origin = format!(r#"{{"url":"file://{root}","dir_info":{{"editable":true}}}}"#);
        checkout.write(&site("own-1.0.dist-info/direct_url.json"), &origin);
        checkout.write(&site("_own.pth"), &format!("{root}/src\n"));
        checkout
    }

    fn root(&self) -> PathBuf {
        canonical(self.0.path()).expect("a path")
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.0.path().join(path);
        fs::create_dir_all(path.parent().expect("a parent")).expect("folders");
        fs::write(path, text).expect("a file");
    }

    fn inputs(&self) -> Result<PassInputs, String> {
        let home = self.root().join(".venv");
        let python = Python {
            program: home.join("bin/python"),
            env: Some(home),
        };
        inputs(&self.root(), &python, &BTreeMap::new())
    }

    /// The facts, without the program, which is one file for both checkouts only in real life.
    fn facts(&self) -> Vec<(String, String)> {
        self.inputs().expect("facts").facts.split_off(1)
    }
}

fn site(path: &str) -> String {
    format!(".venv/lib/python3.12/site-packages/{path}")
}

#[test]
fn two_worktrees_with_the_same_packages_give_the_same_facts() {
    let (one, two) = (Checkout::new(), Checkout::new());
    // A program in `bin` names its own environment, so its hash differs in every worktree.
    two.write(
        &site("pytest-9.1.1.dist-info/RECORD"),
        "pytest/__init__.py,sha256=aa,1\n../../../bin/pytest,sha256=ff,2\n",
    );
    assert_eq!(one.facts(), two.facts());
    assert!(
        one.facts()
            .iter()
            .any(|(name, _)| name == "package pytest-9.1.1")
    );
    let program = one.root().join(".venv/bin/python");
    assert_eq!(one.inputs().expect("facts").files, [program]);
}

#[test]
fn a_changed_package_a_new_plugin_and_another_version_change_the_facts() {
    let changes = [
        (
            "pytest-9.1.1.dist-info/RECORD",
            "pytest/__init__.py,sha256=ab,1\n",
        ),
        ("pytest_cov-7.0.dist-info/RECORD", ""),
        ("hook.pth", "import hook\n"),
        ("loose.py", "x = 1\n"),
    ];
    for (file, text) in changes {
        let (one, two) = (Checkout::new(), Checkout::new());
        two.write(&site(file), text);
        assert_ne!(one.facts(), two.facts(), "{file}");
    }
    let (one, two) = (Checkout::new(), Checkout::new());
    two.write(".venv/pyvenv.cfg", "home = /usr/bin\nversion = 3.13\n");
    assert_ne!(one.facts(), two.facts());
}

#[test]
fn code_that_no_file_here_names_means_no_reuse() {
    let outside = r#"{"url":"file:///elsewhere/own","dir_info":{"editable":true}}"#;
    let changes = [
        (
            site("own-1.0.dist-info/direct_url.json"),
            outside,
            "own-1.0 is installed from outside",
        ),
        (
            site("_own.pth"),
            "/elsewhere/own/src\n",
            "outside the checkout",
        ),
        (site("old-1.0.egg-info"), "", "does not list the files"),
        (
            ".venv/pyvenv.cfg".to_owned(),
            "include-system-site-packages = true\n",
            "the system's packages",
        ),
    ];
    for (file, text, why) in changes {
        let checkout = Checkout::new();
        checkout.write(&file, text);
        let said = checkout.inputs().expect_err(&file);
        assert!(said.contains(why), "{said}");
    }
}
