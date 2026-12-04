use super::*;
use std::fs;

#[test]
fn selects_the_exact_cargo_profile_directory() {
    for (profile, directory) in [
        (None, "debug"),
        (Some("dev"), "debug"),
        (Some("test"), "debug"),
        (Some("release"), "release"),
        (Some("bench"), "release"),
        (Some("profile-ci"), "profile-ci"),
    ] {
        let mut binaries = vec!["cargo".into(), "test".into()];
        if let Some(profile) = profile {
            binaries.extend(["--profile".into(), profile.into()]);
        }
        let cargo = Cargo {
            metadata: Vec::new(),
            binaries,
        };
        assert_eq!(cargo.profile_directory(), directory);
    }
}

#[test]
fn separate_cargo_directories_preserve_the_compilers_inherited_values() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let target = root.join("private-target");
    let build = root.join("private-build");
    write_crate(root);
    let received = [
        ("CARGO_TARGET_DIR", root.join("ordinary-target")),
        ("CARGO_BUILD_TARGET_DIR", root.join("configured-target")),
        ("CARGO_BUILD_BUILD_DIR", root.join("ordinary-build")),
    ];
    let argv = ["cargo", "test", "--no-run", "--message-format=json"].map(str::to_owned);
    let argv = producer_args(&argv, &target, &build).unwrap();
    let output = Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(root)
        .envs(received.iter().map(|(key, value)| (*key, value)))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let executable = artifact(&output.stdout);
    assert!(
        executable.starts_with(&target) || executable.starts_with(&build),
        "produced {executable:?}"
    );
    assert!(target.is_dir());
    assert!(build.read_dir().unwrap().next().is_some());
    assert!(received.iter().all(|(_, path)| !path.exists()));
    let checked = Command::new(executable).envs(received).output().unwrap();
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stdout)
    );
}

fn write_crate(root: &Path) {
    fs::create_dir(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = 'env-witness'\nversion = '0.0.0'\nedition = '2024'\n",
    )
    .unwrap();
    fs::write(
        root.join("src/lib.rs"),
        r#"
        #[test]
        fn compare_compiler_values() {
            for (key, compiled) in [
                ("CARGO_TARGET_DIR", env!("CARGO_TARGET_DIR")),
                ("CARGO_BUILD_TARGET_DIR", env!("CARGO_BUILD_TARGET_DIR")),
                ("CARGO_BUILD_BUILD_DIR", env!("CARGO_BUILD_BUILD_DIR")),
            ] {
                assert_eq!(compiled, std::env::var(key).unwrap());
            }
        }
        "#,
    )
    .unwrap();
}

fn artifact(stdout: &[u8]) -> PathBuf {
    stdout
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
        .find_map(|message| message["executable"].as_str().map(PathBuf::from))
        .expect("Cargo printed a test artifact")
}

#[test]
fn producer_metadata_names_both_private_cargo_directories() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let target = root.join("private-target");
    let build = root.join("private-build");
    write_crate(root);
    let argv = ["cargo", "metadata", "--format-version=1"].map(str::to_owned);
    let argv = producer_args(&argv, &target, &build).unwrap();
    let output = Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(root)
        .env("CARGO_TARGET_DIR", root.join("ordinary-target"))
        .env("CARGO_BUILD_TARGET_DIR", root.join("configured-target"))
        .env("CARGO_BUILD_BUILD_DIR", root.join("ordinary-build"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let translated = producer_metadata_placement(&output.stdout, &target, &build).unwrap();
    let metadata = serde_json::from_slice::<serde_json::Value>(&translated).unwrap();
    assert_eq!(metadata["target_directory"], target.to_str().unwrap());
    assert_eq!(metadata["build_directory"], build.to_str().unwrap());
}
