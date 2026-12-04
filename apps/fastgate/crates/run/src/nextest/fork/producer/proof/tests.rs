use super::*;
use std::fs;
use std::process::{Command, Output};

struct Crate {
    _temp: tempfile::TempDir,
    root: PathBuf,
    cargo: Folder,
}

impl Crate {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("source");
        let cargo = Folder::claim(&temp.path().join("first")).unwrap();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"producer-witness\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        Self {
            _temp: temp,
            root,
            cargo,
        }
    }

    fn source(&self, code: &str) {
        fs::write(self.root.join("src/lib.rs"), code).unwrap();
    }

    fn build(&self, roots: &Roots) -> (PathBuf, bool) {
        let output = Command::new("cargo")
            .current_dir(&self.root)
            .args(["test", "--offline", "--no-run", "--message-format=json"])
            .arg("--config")
            .arg(directory("build-dir", roots.build()))
            .arg("--config")
            .arg(directory("target-dir", roots.target()))
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_BUILD_TARGET_DIR")
            .env_remove("CARGO_BUILD_BUILD_DIR")
            .env_remove("CARGO_MAKEFLAGS")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let messages = String::from_utf8(output.stdout).unwrap();
        let path = messages
            .lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .find_map(|message| message["executable"].as_str().map(PathBuf::from))
            .expect("Cargo named the test executable");
        (path, fresh_messages(&messages))
    }
}

fn directory(key: &str, path: &Path) -> String {
    format!(
        "build.{key}={}",
        toml::Value::String(path.to_str().unwrap().to_owned())
    )
}

fn run(path: &Path) -> Output {
    Command::new(path).arg("becomes_red").output().unwrap()
}

#[test]
fn old_cargo_executable_cannot_credit_the_new_sources() {
    let fixture = Crate::new();
    fixture.source("#[test] fn becomes_red() { assert_eq!(1, 1); }");
    let generation = Generation::claim(&fixture.cargo).unwrap();
    let roots = generation.open(&fixture.cargo).unwrap();
    assert!(roots.pristine());
    let (old, fresh) = fixture.build(&roots);
    assert!(fresh);
    assert!(run(&old).status.success());
    let (warm, freshly_compiled) = fixture.build(&roots);
    assert_eq!(warm, old);
    assert!(!freshly_compiled, "Cargo reused A's artifact");

    fixture.source("#[test] fn becomes_red() { assert_eq!(1, 2); }");
    assert!(
        run(&old).status.success(),
        "the earlier executable still says A passes"
    );
    assert!(
        !roots.pristine(),
        "a producer cannot bind that warm executable to B"
    );

    let new_folder = Folder::claim(&fixture.cargo.path().with_file_name("second")).unwrap();
    let new_generation = Generation::claim(&new_folder).unwrap();
    let new_roots = new_generation.open(&new_folder).unwrap();
    assert!(new_roots.pristine());
    let (new, fresh) = fixture.build(&new_roots);
    assert!(fresh);
    assert!(
        !run(&new).status.success(),
        "the fresh executable actually checks B"
    );
    assert!(
        new_roots.identity(&old).is_none(),
        "A is outside B's owned generation"
    );
}

#[test]
fn a_witness_is_invalidated_if_the_same_executable_path_is_replaced() {
    let fixture = Crate::new();
    fixture.source("#[test] fn becomes_red() {}");
    let generation = Generation::claim(&fixture.cargo).unwrap();
    let roots = generation.open(&fixture.cargo).unwrap();
    let (executable, _) = fixture.build(&roots);
    let witness = Witness::snapshot(
        &fixture.root,
        &roots,
        executable.clone(),
        Instant::now() + std::time::Duration::from_secs(5),
    )
    .expect("executable fingerprint from compiler output");
    assert!(witness.check(&roots));
    let replacement = executable.with_extension("replacement");
    fs::copy(&executable, &replacement).unwrap();
    fs::rename(replacement, executable).unwrap();
    assert!(!witness.check(&roots));
}

#[test]
fn a_configured_compiler_cache_refuses_producer_evidence() {
    let fixture = Crate::new();
    fs::create_dir(fixture.root.join(".cargo")).unwrap();
    fs::write(
        fixture.root.join(".cargo/config.toml"),
        "[build]\nrustc-workspace-wrapper = 'wrapper'\n",
    )
    .unwrap();
    assert!(!crate::builds::seed::direct_compiler_supported(&fixture.root).unwrap());
}

#[test]
fn a_nonexclusive_open_cannot_relabel_an_imported_executable() {
    use fastgate_observe::{Base, Follow, Outcome};

    let fixture = Crate::new();
    let generation = Generation::claim(&fixture.cargo).unwrap();
    let roots = generation.open(&fixture.cargo).unwrap();
    let original = fixture.root.join("old-test");
    let installed = roots.target().join("test");
    let call = |order, path: &Path, call, act, flags: &str| Question {
        order,
        path: path.to_owned(),
        call,
        act,
        flags: flags.to_owned(),
        base: Base::Root,
        follow: Follow::Follow,
        outcome: Outcome::Ok,
        pid: 1,
        kernel: None,
    };
    for destination in [installed.clone(), roots.target().join("other/../test")] {
        for operation in ["linkat", "renameat"] {
            let mut opened = call(1, &installed, "openat", Act::Open, "O_RDONLY|O_CREAT");
            opened.kernel = Some(Kernel::Path(installed.clone()));
            let log = QuestionLog::from_parts(
                fixture.root.clone(),
                fixture.root.clone(),
                vec![
                    call(0, &original, operation, Act::Change, ""),
                    call(0, &destination, operation, Act::Change, ""),
                    opened,
                    call(2, &installed, "execve", Act::Exec, ""),
                ],
                Vec::new(),
                0,
            );
            let made = made_in_trace(&roots, &log);
            assert!(!made.created.contains(&installed));
            assert!(!made.executed.contains(&installed));
        }
    }
}
