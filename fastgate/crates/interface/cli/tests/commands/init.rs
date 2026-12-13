use crate::common::{Sample, code, stderr, stdout};
use fastgate_workspace::config::{Find, LoadOptions, PROJECT_FILE, load};
use rustix::fs::{CWD, Mode, mkfifoat};
use serde_json::json;
use std::fs;
use std::path::Path;
use std::process::Stdio;

#[test]
fn init_loads_a_commented_config_for_each_discovered_language() {
    let sample = fresh();
    let root = sample.dir.path();
    write_manifests(root);
    let (doc, output) = sample.json(&["init"]);
    assert_eq!(code(&output), 0, "{}", stdout(&output));
    assert_eq!(
        doc["targets"],
        json!(["rust-core", "js-org-web", "py-tools"])
    );
    let path = root.join(PROJECT_FILE);
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("# Changes select all default targets"));
    assert!(
        !root.join("test-ran").exists(),
        "discovery only reads manifests"
    );
    let loaded = load(&LoadOptions::files_only(Find::File(path))).unwrap();
    let targets = &loaded.project.target;
    assert_eq!(
        targets["rust-core"].value.manifest.as_ref().unwrap().value,
        "crates/core/Cargo.toml"
    );
    let js = &targets["js-org-web"].value;
    assert_eq!(js.cwd.as_ref().unwrap().value, "packages/web");
    assert_eq!(js.command.as_ref().unwrap().value, ["pnpm", "run", "test"]);
    let py = &targets["py-tools"].value;
    assert_eq!(
        py.command.as_ref().unwrap().value,
        ["python", "-m", "pytest"]
    );

    let (plan, result) = sample.json(&["plan", "--changed", "HEAD"]);
    assert_eq!(code(&result), 0, "{}", stdout(&result));
    let mut selected = plan["targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|target| target["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    selected.sort_unstable();
    assert_eq!(selected, ["js-org-web", "py-tools", "rust-core"]);
}

#[test]
fn init_will_not_clobber_an_existing_destination() {
    let sample = Sample::new();
    let path = sample.dir.path().join(PROJECT_FILE);
    let before = fs::read(&path).unwrap();
    let out = sample.run(&["init"]);
    assert_eq!(code(&out), 2);
    assert!(stderr(&out).contains("already exists"));
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn two_init_invocations_allow_exactly_one_writer() {
    let sample = fresh();
    write(
        sample.dir.path(),
        "pyproject.toml",
        "[project]\nname = 'tools'\n",
    );
    let spawn = || {
        sample
            .command()
            .arg("init")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap()
    };
    let one = spawn();
    let two = spawn();
    let mut codes = [
        code(&one.wait_with_output().unwrap()),
        code(&two.wait_with_output().unwrap()),
    ];
    codes.sort_unstable();
    assert_eq!(codes, [0, 2]);
    let bytes = fs::read_to_string(sample.dir.path().join(PROJECT_FILE)).unwrap();
    assert!(bytes.contains("[target.py-tools]"));
}

#[test]
fn a_broken_manifest_leaves_no_partial_config() {
    let sample = fresh();
    let root = sample.dir.path();
    write(root, "pyproject.toml", "[project]\nname = 'tools'\n");
    write(root, "package.json", "{bad");
    let out = sample.run(&["init"]);
    assert_eq!(code(&out), 2);
    assert!(stderr(&out).contains("package.json"));
    assert!(!root.join(PROJECT_FILE).exists());
}

#[test]
fn init_refuses_a_manifest_it_cannot_read_safely() {
    let big = format!("{{}}{}", " ".repeat(8 << 20));
    type Make<'a> = &'a dyn Fn(&Path);
    let cases: [(Make, &str); 4] = [
        (
            &|at| mkfifoat(CWD, at, Mode::RUSR | Mode::WUSR).unwrap(),
            "manifest is not a regular file",
        ),
        (
            &|at| std::os::unix::fs::symlink("real.json", at).unwrap(),
            "Too many levels of symbolic links",
        ),
        (
            &|at| fs::write(at, &big).unwrap(),
            "manifest exceeds the size limit",
        ),
        (
            &|at| fs::write(at, b"{\"name\": \"\xff\"}").unwrap(),
            "stream did not contain valid UTF-8",
        ),
    ];
    for (make, why) in cases {
        let sample = fresh();
        let root = sample.dir.path();
        write(root, "real.json", "{}");
        make(&root.join("package.json"));
        let out = sample.run(&["init"]);
        assert_eq!(code(&out), 2, "{why}: {}", stdout(&out));
        assert!(stderr(&out).contains(why), "{}", stderr(&out));
        assert!(!root.join(PROJECT_FILE).exists());
    }
}

#[test]
fn init_refuses_workspace_globs_with_a_symlinked_prefix() {
    for glob in ["crates/*", "crates/**/core"] {
        let sample = fresh();
        let root = sample.dir.path();
        let outside = tempfile::tempdir().unwrap();
        write(
            outside.path(),
            "core/Cargo.toml",
            "[package]\nname='core'\n",
        );
        write(
            root,
            "Cargo.toml",
            &format!("[package]\nname='root'\n[workspace]\nmembers=['{glob}']\n"),
        );
        std::os::unix::fs::symlink(outside.path(), root.join("crates")).unwrap();

        let out = sample.run(&["init"]);
        assert_eq!(code(&out), 2, "{glob}: {}", stdout(&out));
        assert!(stderr(&out).contains("crates"), "{}", stderr(&out));
        assert!(stderr(&out).contains("workspace path traverses a symbolic link"));
        assert!(!root.join(PROJECT_FILE).exists());
    }
}

#[test]
fn init_accepts_dot_slash_and_keeps_excluded_subtrees_out() {
    let sample = fresh();
    let root = sample.dir.path();
    write(
        root,
        "package.json",
        r#"{
        "name":"root","scripts":{"test":"true"},
        "workspaces":["./","packages/**","!packages/vendor"]
    }"#,
    );
    write(
        root,
        "packages/lib/sub/package.json",
        r#"{"name":"lib","scripts":{"test":"true"}}"#,
    );
    write(root, "packages/vendor/sub/package.json", "not json");
    std::os::unix::fs::symlink(root.join("packages"), root.join("unrelated")).unwrap();

    let (doc, out) = sample.json(&["init"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    assert_eq!(doc["targets"], json!(["js-root", "js-lib"]));
}

fn fresh() -> Sample {
    let sample = Sample::new();
    fs::remove_file(sample.dir.path().join(PROJECT_FILE)).unwrap();
    sample
}

fn write_manifests(root: &Path) {
    write(
        root,
        "Cargo.toml",
        "[workspace]\nmembers=['crates/*']\nexclude=['crates/hidden']\n",
    );
    write(root, "crates/core/Cargo.toml", "[package]\nname='core'\n");
    write(root, "crates/hidden/Cargo.toml", "not toml");
    write(
        root,
        "package.json",
        r#"{
        "packageManager":"pnpm@9.1.0",
        "workspaces":{"packages":["packages/*","!packages/hidden"]}
    }"#,
    );
    write(
        root,
        "packages/web/package.json",
        r#"{
        "name":"@org/web","scripts":{"test":"touch ../../test-ran"}
    }"#,
    );
    write(
        root,
        "packages/no-tests/package.json",
        r#"{"name":"no-tests"}"#,
    );
    write(root, "packages/hidden/package.json", "not json");
    write(
        root,
        "pyproject.toml",
        "[project]\nname='tools'\n[tool.poetry]\npackage-mode=false\n",
    );
}

fn write(root: &Path, relative: &str, text: &str) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}
