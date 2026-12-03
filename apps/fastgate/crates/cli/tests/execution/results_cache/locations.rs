use super::*;
use std::fs;

#[test]
#[ignore = "requires the user systemd manager"]
fn covered_command_working_directories_and_rust_manifests_keep_their_ancestors() {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(root.join(".git/info/exclude"), "build/\nout/\n").unwrap();
    fs::write(
        root.join("fastgate.toml"),
        r#"
[cache]
git-ignore = false

[target.t]
runner = "command"
command = ["/bin/true"]
cache-inputs = "declared"
owns = ["app/**"]

[target.command]
runner = "command"
command = ["/bin/sh", "test.sh"]
cwd = "app/build/suite"
covered-by = ["t"]

[target.rust]
runner = "rust"
manifest = "app/out/native/Cargo.toml"
covered-by = ["t"]
"#,
    )
    .unwrap();
    let script = "app/build/suite/test.sh";
    let source = "app/out/native/src/lib.rs";
    for (path, data) in [
        (script, "exit 0"),
        (source, "pub fn value() -> bool { true }"),
        (
            "app/out/native/Cargo.toml",
            "[package]\nname = 'native'\nversion = '0.0.0'\n",
        ),
    ] {
        let file = root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, data).unwrap();
    }
    let run = || run_with_sample_rate(&sample, "0");
    let (first, out) = run();
    assert_eq!(code(&out), 0, "{first}");
    assert_eq!(first["cache"][0]["decision"], "miss", "{first}");
    for (path, data) in [
        (script, "exit 1"),
        (source, "pub fn value() -> bool { false }"),
    ] {
        fs::write(root.join(path), data).unwrap();
        let (edited, out) = run();
        assert_eq!(code(&out), 0, "{edited}");
        assert_eq!(edited["cache"][0]["decision"], "miss", "{edited}");
        assert!(
            edited["cache"][0]["why"].as_str().unwrap().contains(path),
            "{edited}"
        );
    }
}
