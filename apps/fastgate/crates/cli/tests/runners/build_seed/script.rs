use super::{ARGS, Project, assert_json_exit, git, stdout};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const DEPENDENCY: &str = r#"
[package]
name = "script-fixture"
version = "0.1.0"
edition = "2024"
"#;
const WATCH: &str = r#"println!("cargo:rerun-if-changed=build.rs");"#;
const PATH_CHECK: &str = r#"
#[test]
fn embeds_the_local_path() {
    assert!(script_fixture::value().starts_with(concat!(env!("CARGO_MANIFEST_DIR"), "/target/")));
}
"#;
const ENV_CHECK: &str = r#"
#[test]
fn embeds_the_current_value() {
    assert_eq!(script_fixture::value(), std::env::var("SEED_FIXTURE_VALUE").unwrap());
}
"#;

fn fixture(script: &str, library: &str, test: &str) -> Project {
    let mut project = Project::scaffold();
    let dependency = project.area.path().join("dependency");
    fs::create_dir_all(dependency.join("src")).unwrap();
    fs::write(dependency.join("Cargo.toml"), DEPENDENCY).unwrap();
    fs::write(dependency.join("src/lib.rs"), library).unwrap();
    fs::write(
        dependency.join("build.rs"),
        format!("fn main() {{ {script} }}"),
    )
    .unwrap();
    git(&dependency, &["init", "-q", "-b", "main"]);
    git(&dependency, &["add", "-A"]);
    git(&dependency, &["commit", "-qm", "Build script fixture"]);

    project.cargo_home = Some(project.area.path().join("cargo"));
    let manifest = format!(
        "{}\n[dependencies]\nscript-fixture = {{ git = \"file://{}\" }}\n",
        DEPENDENCY.replace("script-fixture", "seed-fixture"),
        dependency.display()
    );
    project.finish(&manifest, test);
    project
}

fn archive(project: &Project) -> PathBuf {
    let units = project.donor.join("target/debug/build/script-fixture");
    let unit = fs::read_dir(&units)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.join("fingerprint/lib-script_fixture").is_file())
        .unwrap_or_else(|| panic!("missing compiled library in {}", units.display()));
    let hash = unit.file_name().unwrap().to_str().unwrap();
    unit.join(format!("out/libscript_fixture-{hash}.rlib"))
}

fn inode(path: &Path) -> u64 {
    path.metadata().unwrap().ino()
}

fn receiver_run(project: &Project, env: &[(&str, &str)], count: usize) {
    let run = project.run_with(&project.receiver, "1", ARGS, env);
    let result = assert_json_exit(&run, 0);
    let seed = result["targets"][0]["build_seed"][0]
        .as_str()
        .unwrap_or_else(|| panic!("missing seed in {}", stdout(&run)));
    assert!(seed.starts_with(&format!("seeded {count} ")), "{seed}");
}

fn rebuilds_library(project: &Project, count: usize) {
    assert_json_exit(&project.run(&project.donor, "0", ARGS), 0);
    let donor = archive(project);
    receiver_run(project, &[], count);
    assert_ne!(inode(&project.receiver_unit(&donor)), inode(&donor));
}

#[test]
fn an_embedded_out_dir_rebuilds_the_library() {
    let project = fixture(
        &format!(
            r#"{WATCH}
            let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
            std::fs::write(out.join("asset.txt"), "asset").unwrap();"#
        ),
        r#"pub fn value() -> &'static str { env!("OUT_DIR") }"#,
        PATH_CHECK,
    );
    rebuilds_library(&project, 2);
}

#[test]
fn a_donor_path_in_rustc_env_rebuilds_the_script_and_library() {
    let project = fixture(
        &format!(
            r#"{WATCH}
            println!("cargo::rustc-env=FIXTURE_PATH={{}}", std::env::var("OUT_DIR").unwrap());"#
        ),
        r#"pub fn value() -> &'static str { env!("FIXTURE_PATH") }"#,
        PATH_CHECK,
    );
    rebuilds_library(&project, 1);
}

#[test]
fn a_donor_link_arg_reruns_the_script_and_invalidates_the_seeded_library() {
    let project = fixture(
        &format!(
            r#"{WATCH}
            println!("cargo:rustc-link-arg=-Wl,-rpath,{{}}", std::env::var("OUT_DIR").unwrap());"#
        ),
        "pub fn value() -> u32 { 42 }",
        "#[test] fn works() { assert_eq!(script_fixture::value(), 42); }",
    );
    rebuilds_library(&project, 2);
}

#[test]
fn a_generated_file_with_a_donor_path_is_regenerated() {
    let test = r#"
        #[test]
        fn builds_with_the_local_path() {
            let units = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("target/debug/build/script-fixture");
            let path = std::fs::read_dir(&units).unwrap()
                .map(|unit| unit.unwrap().path().join("out/path.txt"))
                .find(|path| path.is_file()).unwrap();
            let contents = std::fs::read_to_string(&path).unwrap();
            assert_eq!(contents, path.parent().unwrap().to_str().unwrap());
        }
    "#;
    let project = fixture(
        &format!(
            r#"{WATCH}
            let path = std::env::var("OUT_DIR").unwrap();
            std::fs::write(std::path::Path::new(&path).join("path.txt"), &path).unwrap();"#
        ),
        "pub fn value() -> u32 { 42 }",
        test,
    );
    rebuilds_library(&project, 2);
}

#[test]
fn a_changed_environment_invalidates_a_seeded_script_and_library() {
    let project = fixture(
        r#"
        println!("cargo:rerun-if-env-changed=SEED_FIXTURE_VALUE");
        println!("cargo:rustc-env=FIXTURE_VALUE={}", std::env::var("SEED_FIXTURE_VALUE").unwrap());
        "#,
        r#"pub fn value() -> &'static str { env!("FIXTURE_VALUE") }"#,
        ENV_CHECK,
    );
    let original = [("SEED_FIXTURE_VALUE", "original")];
    assert_json_exit(&project.run_with(&project.donor, "0", ARGS, &original), 0);
    let donor = archive(&project);
    let receiver = project.receiver_unit(&donor);
    receiver_run(&project, &original, 3);
    assert_eq!(inode(&receiver), inode(&donor));

    fs::remove_dir_all(project.receiver.join("target")).unwrap();
    receiver_run(&project, &[("SEED_FIXTURE_VALUE", "changed")], 3);
    assert_ne!(inode(&receiver), inode(&donor));
}
