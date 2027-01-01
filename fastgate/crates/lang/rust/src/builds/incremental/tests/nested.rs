use crate::builds::*;
use std::fs;
use std::process::Command;

#[test]
fn independent_nested_cargo_fixtures_keep_their_own_targets() {
    let fixture = crate::builds::tests::other_filesystem().expect("fixture tmpfs");
    let root = fixture.path();
    for (name, source) in [
        (
            "first",
            "#[test] fn first() { println!(\"proof-of-first\"); }",
        ),
        (
            "second",
            "#[test] fn second() { println!(\"proof-of-second\"); }",
        ),
    ] {
        let nested = root.join(name);
        fs::create_dir_all(nested.join("src")).expect("nested crate");
        fs::write(
            nested.join("Cargo.toml"),
            "[package]\nname = 'same-fixture'\nversion = '0.1.0'\nedition = '2024'\n",
        )
        .expect("nested manifest");
        fs::write(nested.join("src/lib.rs"), source).expect("nested sources");
    }
    fs::create_dir(root.join("src")).expect("outer sources");
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = 'outer-fixture'\nedition = '2024'\n",
    )
    .expect("outer manifest");
    fs::write(
        root.join("src/lib.rs"),
        r#"
#[test]
fn nested_cargo() {
use std::{path::Path, process::Command};
let root = Path::new(env!("CARGO_MANIFEST_DIR"));
for name in ["first", "second"] {
    let nested = root.join(name);
    let output = Command::new(env!("CARGO"))
        .args(["test", "--offline", "--quiet", "--", "--nocapture"])
        .current_dir(&nested)
        .output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains(&format!("proof-of-{name}")));
    assert!(nested.join("target/debug").is_dir(), "nested Cargo used a foreign target");
}
}
"#,
    )
    .expect("code that invokes both nested workers");
    let ram = root.join("ram").join("outer");
    {
        fs::create_dir_all(&ram).unwrap();
        std::os::unix::fs::symlink("/usr/bin/env", ram.join(incremental::WRAPPER)).unwrap();
    }
    let base = ["cargo", "test", "--offline", "--quiet"]
        .map(String::from)
        .to_vec();
    let argv = cargo_command(&Placement::Ram(ram.clone()), base);
    let output = Command::new(env!("CARGO"))
        .args(&argv[1..])
        .current_dir(root)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .env_remove("CARGO_BUILD_BUILD_DIR")
        .output()
        .expect("outer Cargo");
    assert!(output.status.success(), "{output:?}");
    assert!(
        root.join("target/debug").is_dir() && !ram.join("debug").exists(),
        "the outer target also stays on disk"
    );
}
