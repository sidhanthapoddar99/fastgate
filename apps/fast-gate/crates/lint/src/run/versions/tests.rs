use super::*;
use crate::tool::{Mode as CheckMode, Tool};
use fast_gate_process::process::capture::Session;

#[test]
fn the_same_binary_reuses_one_version_and_an_in_place_edit_misses() {
    // Cargo supplies loader paths to its own tests. The production cache conservatively
    // skips a tool when those overrides are present.
    const CHILD: &str = "FG_TEST_DIRECT_BINARY_VERSION";
    if std::env::var_os(CHILD).is_none() {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args(["--exact", "run::versions::tests::the_same_binary_reuses_one_version_and_an_in_place_edit_misses"])
            .env(CHILD, "1");
        for (key, _) in std::env::vars_os() {
            if key.as_encoded_bytes().starts_with(b"LD_") {
                child.env_remove(key);
            }
        }
        let output = parallel(|| child.output());
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        return;
    }
    test_reuse_and_invalidation();
}

fn test_reuse_and_invalidation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ruff");
    compile_fixture(dir.path(), &path);
    let original = path.metadata().unwrap().modified().unwrap();
    let unit = fixture_unit();
    let cache = dir.path().join("versions");
    let session = Session::new().unwrap();
    let ctx = Ctx {
        root: dir.path(),
        project_files: &[],
        tracked_files: &[],
        mode: CheckMode::Check,
        threads: 1,
        limit: std::time::Duration::from_secs(10),
        control: super::super::Control {
            session: Some(&session),
            tool_versions: Some(&cache),
            ..Default::default()
        },
    };
    let first = Binary::open(&unit, &ctx).unwrap();
    assert_eq!(first.version(&unit, &ctx).unwrap(), unit.version);
    let entry = first.entry(&unit);
    let receipt: Receipt = serde_json::from_slice(&std::fs::read(&entry).unwrap()).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(receipt.sha256, <[u8; 32]>::from(Sha256::digest(&bytes)));
    let warm = Binary::open(&unit, &ctx).unwrap();
    assert_eq!(warm.version(&unit, &ctx).unwrap(), unit.version);
    let calls = dir.path().join("calls");
    assert_eq!(std::fs::read_to_string(&calls).unwrap(), "version\n");

    edit_version(&path, &bytes, original);
    let later = Binary::open(&unit, &ctx).unwrap();
    assert!(warm.verify(&unit, &ctx).is_err());
    assert_eq!(later.identity.mtime, receipt.binary.mtime);
    assert!(later.cached(&entry, &unit).is_none());
    let failure = later.version(&unit, &ctx).unwrap_err();
    assert_eq!(
        failure.code.id,
        fast_gate_diag::codes::lint::TOOL_VERSION.id
    );
    assert_eq!(
        std::fs::read_to_string(&calls).unwrap(),
        "version\nversion\n"
    );

    let mut wrapper = unit;
    wrapper.launcher = vec!["sh".to_owned()];
    assert!(Binary::open(&wrapper, &ctx).is_none());
}

fn compile_fixture(root: &Path, path: &Path) {
    let source = root.join("tool.c");
    std::fs::write(
        &source,
        r#"#include <stdio.h>
int main(void) {
FILE *log = fopen("calls", "a");
if (!log) return 3;
fputs("version\n", log);
fclose(log);
puts("ruff 1.2.3");
return 0;
}
"#,
    )
    .unwrap();
    let compiled = parallel(|| {
        std::process::Command::new("cc")
            .arg(source)
            .arg("-o")
            .arg(path)
            .status()
    });
    assert!(compiled.success());
}

fn fixture_unit() -> Unit {
    Unit {
        name: "fixture".into(),
        tool: Tool::Ruff,
        root: String::new(),
        paths: Vec::new(),
        launcher: Vec::new(),
        executable: Some("./ruff".into()),
        version: "1.2.3".into(),
        project_file: None,
        args: Vec::new(),
    }
}

fn edit_version(path: &Path, bytes: &[u8], original: std::time::SystemTime) {
    let offset = bytes.windows(5).position(|word| word == b"1.2.3").unwrap();
    let edit = File::options().write(true).open(path).unwrap();
    edit.write_all_at(b"2", offset as u64).unwrap();
    edit.set_modified(original).unwrap();
    drop(edit);
}

fn parallel<T>(run: impl FnOnce() -> io::Result<T>) -> T {
    fast_gate_process::process::tree::with_parallel_children(run)
        .unwrap()
        .unwrap()
}
