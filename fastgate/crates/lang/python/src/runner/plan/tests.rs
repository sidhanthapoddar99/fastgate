use super::*;

/// A project with a test folder of its own, and a second one behind a link in it.
fn linked(to: &Path) -> (tempfile::TempDir, Vec<String>) {
    let root = tempfile::tempdir().expect("a folder");
    let at = |name: &str| root.path().join(name);
    for folder in ["tests", "core/tests"] {
        std::fs::create_dir_all(at(folder)).expect("a folder");
    }
    for name in ["tests/test_a.py", "core/tests/test_b.py"] {
        std::fs::write(at(name), "x".repeat(200)).expect("a file");
    }
    std::os::unix::fs::symlink(to, at("tests/core")).expect("a link");
    let names = ["core/tests/test_b.py", "tests/core", "tests/test_a.py"];
    (root, names.map(str::to_owned).to_vec())
}

/// The names of the files below `folder`, with the guessed time of each and the name it stays with.
fn below(to: &Path, folder: &str) -> Vec<(String, f64, Option<String>)> {
    let (root, files) = linked(to);
    let costs = sizes(root.path(), &files, &|name| name.starts_with(folder));
    let rows = costs.into_iter();
    rows.map(|(name, cost)| (name, cost.ms, cost.needs))
        .collect()
}

fn alone(name: &str) -> (String, f64, Option<String>) {
    (name.to_owned(), 2.0, None)
}

#[test]
fn a_test_file_behind_a_link_has_both_its_names_in_one_group() {
    let to = Path::new("../core/tests");
    let own = "core/tests/test_b.py";
    let link = ("tests/core/test_b.py".to_owned(), 0.0, Some(own.to_owned()));
    let all = [alone(own), link.clone(), alone("tests/test_a.py")];
    assert_eq!(below(to, ""), all);
    assert_eq!(below(to, "tests/"), all);
    assert_eq!(below(to, "core/"), [alone(own), link]);
}

#[test]
fn a_link_to_a_folder_around_it_or_outside_the_project_gives_no_second_name() {
    let elsewhere = tempfile::tempdir().expect("a folder");
    for to in [Path::new("."), Path::new(".."), elsewhere.path()] {
        let all = [alone("core/tests/test_b.py"), alone("tests/test_a.py")];
        assert_eq!(below(to, ""), all, "{}", to.display());
    }
}

const PLACE_EXAMPLES: &[(&str, &str, bool)] = &[
    ("tests/api/test_a.py", "tests/api", true),
    ("tests/api/test_a.py", "tests/api/", true),
    ("tests/api/linked/test_b.py", "tests/api", true),
    ("pkg/tests/api/test_a.py", "tests/api", true),
    ("tests/api/test_a.py", "./tests/api", true),
    ("tests/api/test_a.py", "./tests/api/", true),
    ("pkg/tests/api/test_a.py", "./tests/api", false),
    ("tests/api-old/test_a.py", "tests/api", false),
    ("tests/api-old/test_a.py", "./tests/api", false),
    ("mytests/api/test_a.py", "tests/api", false),
    ("ba/a/a/c.py", "a/a", true),
    ("tests/api/test_a.py", "test_a.py", true),
    ("tests/api/my_test_a.py", "test_a.py", false),
    ("tests/api/test_a.py.bak", "test_a.py", false),
    ("test_a.py", "./test_a.py", true),
    ("tests/api/test_a.py", "./test_a.py", false),
    ("src/a folder/x.py", "a folder/", true),
    ("src/a folder-old/x.py", "a folder/", false),
    ("tests/api/test_a.py", "api", false),
    ("tests/api/test_a.py", "./", false),
    ("tests/api/test_a.py", "/", false),
];

#[test]
fn the_place_rule_in_rust_and_python_agrees_on_every_example() {
    for &(file, text, want) in PLACE_EXAMPLES {
        assert_eq!(
            fastgate_run::contract::in_place(file, text),
            want,
            "rust: file={file:?}, text={text:?}"
        );
    }
    let python = std::env::var("FG_PYTEST_PYTHON")
        .ok()
        .or_else(|| {
            ["python3", "python"].into_iter().find_map(|name| {
                std::process::Command::new(name)
                    .arg("--version")
                    .output()
                    .ok()
                    .filter(|out| out.status.success())
                    .map(|_| name.to_owned())
            })
        })
        .expect("a Python interpreter to test reporters/pytest/plugin.py");
    let cases = serde_json::to_string(PLACE_EXAMPLES).expect("table JSON");
    let plugin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../reporters/pytest/plugin.py");
    let check = r#"
import json, sys, types
sys.modules["pytest"] = types.SimpleNamespace(hookimpl=lambda **k: (lambda f: f))
ns = {}
with open(sys.argv[1], encoding="utf-8") as f:
    exec(f.read(), ns)
in_place, Selection = ns["in_place"], ns["Selection"]
for file, text, want in json.loads(sys.argv[2]):
    got = in_place(file, text)
    assert got == want, f"python: file={file!r} text={text!r} got={got} want={want}"
sel = Selection("/root/", [], ["tests/api"])
assert not sel.leaves_out("tests/api/check_b.py")
assert sel.leaves_out("tests/other/test_o.py")
assert sel.takes(("tests/api/check_b.py", "test_hidden"))
assert not sel.takes(("tests/other/test_o.py", "test_x[/tests/api/ b]"))
"#;
    let out = std::process::Command::new(python)
        .args(["-c", check])
        .arg(&plugin)
        .arg(&cases)
        .output()
        .expect("run python check");
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
