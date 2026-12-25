//! A service under the tests of a language.
use super::*;

/// The largest suites are written in Rust, where each test is a process of its own. The end of a
/// copy takes longer here than the run gives to what a group left behind, so a proof that nothing is
/// left would end it halfway if it did not wait for it.
#[test]
fn each_rust_test_has_a_copy_of_its_own() {
    const RUST: &str = "\
language: rust
paths: [src/**, Cargo.toml, Cargo.lock]
lint: false
format: false
typecheck: false
test:
  unit:
    resources: [database.fake: { refresh: each-test }]
    env: { LOG: 'ROOT', FULL: '{DATABASE_URL}?schema=a' }
";
    let one = "#[test] fn NAME() { super::check() }\n";
    let tests: String = (0..6)
        .map(|n| one.replace("NAME", &format!("t{n}")))
        .collect();
    let source = format!(
        r#"#[cfg(test)]
fn check() {{
    let var = |name: &str| std::env::var(name).unwrap();
    assert_eq!(var("FULL"), var("DATABASE_URL") + "?schema=a");
    assert!(std::env::var("DB_NAME").is_err());
    let client = std::process::Command::new("sh").arg("client.sh").output().unwrap();
    assert!(client.status.success(), "{{client:?}}");
}}
#[cfg(test)]
mod tests {{ {tests} }}
"#
    );
    let cargo = "[package]\nname='served'\nversion='0.1.0'\nedition='2024'\n";
    let files = [
        ("src/lib.rs", source.as_str()),
        ("Cargo.toml", cargo),
        (".gitignore", "/target\n"),
    ];
    project(RUST, &files, |p, state, env| {
        common::fixture::lock(p.dir.path(), "served");
        common::commit(p.dir.path(), "a lock file");
        let homes = common::fixture::tool_homes();
        let toolchain = std::env::var("RUSTUP_TOOLCHAIN").ok();
        let mut env = env.to_vec();
        env.push(("FG_TEST_SHORT_RETIREMENT", "1"));
        env.extend(
            homes
                .iter()
                .map(|(name, path)| (*name, path.to_str().unwrap())),
        );
        env.extend(
            toolchain
                .iter()
                .map(|name| ("RUSTUP_TOOLCHAIN", name.as_str())),
        );
        std::fs::write(state.join("slow-drop"), "").unwrap();
        let run = ["run", "api.unit", "--json"];
        let (doc, out) = p.json(&run, &env);
        assert!(out.status.success(), "{doc:#} {}", stderr(&out));
        let used: BTreeSet<_> = said(state, "test").into_iter().collect();
        assert_eq!(used.len(), 6, "{doc:#}");
        assert_eq!(said(state, "start").len(), 1);
        assert_eq!(said(state, "made").len(), said(state, "drop").len());
        assert_eq!(copies(state), Vec::<String>::new());
        let (doc, _) = p.json(&run, &env);
        common::assert_reused(&doc, &["api.unit"]);
    });
}

/// pytest runs many tests in one program, so the program has one copy.
#[test]
#[ignore = "requires FG_PYTEST_PYTHON, a Python with pytest and pytest-xdist"]
fn a_pytest_program_has_the_service_fresh_once() {
    const PYTHON: &str = "\
language: python
paths: [tests/**]
lint: false
format: false
typecheck: false
test:
  unit:
    split: false
    resources: [database.fake: { refresh: true }]
    env: { LOG: 'ROOT', FULL: '{DATABASE_URL}?schema=a' }
";
    let tests = r#"import os, subprocess
def test_first():
    assert "DB_NAME" not in os.environ
    subprocess.run(["sh", "client.sh"], check=True)
def test_second():
    assert os.environ["FULL"].endswith("?schema=a")
"#;
    let python = std::env::var("FG_PYTEST_PYTHON").unwrap();
    let tools = Path::new(&python).parent().unwrap().to_str().unwrap();
    let path = format!("{tools}:{}", std::env::var("PATH").unwrap());
    let files = [
        ("tests/test_api.py", tests),
        (".gitignore", "__pycache__/\n.pytest_cache/\n"),
    ];
    project(PYTHON, &files, |p, state, env| {
        let env = [env, &[("PATH", path.as_str())]].concat();
        let (doc, out) = p.json(&["run", "api.unit", "--json"], &env);
        assert!(out.status.success(), "{doc:#} {}", stderr(&out));
        assert_eq!(doc["cases"]["passed"], 2, "{doc:#}");
        assert_eq!(
            (said(state, "copy").len(), said(state, "test").len()),
            (1, 1)
        );
        assert_eq!(copies(state), Vec::<String>::new());
    });
}
