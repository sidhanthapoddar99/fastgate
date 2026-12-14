//! An absent named input is checked by its own path. A folder made beside it, as a build makes its
//! output folder next to an absent optional config, or an unrelated file added to a search folder,
//! leaves it absent, so a command's two snapshots still agree. The input appearing is a change.

use super::*;
use std::ffi::OsString;

/// The project's configs and an absent optional one beside them, and a search path that starts
/// with `bin`, an empty folder outside the checkout.
struct Absent {
    fixture: Fixture,
    configs: [PathBuf; 2],
    bin: tempfile::TempDir,
    search: OsString,
}

impl Absent {
    fn new() -> Self {
        let fixture = Fixture::new("", "default", Some("test.sh"));
        let configs = [
            fixture.project.file.clone(),
            fixture.project.root.join("fastgate.local.toml"),
        ];
        let bin = tempfile::tempdir().unwrap();
        let folders = [bin.path(), Path::new("/usr/bin"), Path::new("/bin")];
        let search = std::env::join_paths(folders).unwrap();
        Self {
            fixture,
            configs,
            bin,
            search,
        }
    }

    fn root(&self) -> &Path {
        &self.fixture.project.root
    }

    fn snapshot(&self) -> RunInputs {
        let tools = [shell()];
        let request = Request {
            configs: &self.configs,
            search: &self.search,
            around: Around {
                programs: &["sh"],
                ..Around::default()
            },
            ..self.fixture.request(self.root(), &tools)
        };
        let inputs = verdict(&request, &Derived::default()).unwrap();
        let candidate = self.bin.path().join("sh");
        for absent in [Path::new("fastgate.local.toml"), &candidate] {
            assert!(
                inputs.stamps().iter().any(|stamp| stamp.key().0 == absent),
                "{absent:?} is not an input"
            );
        }
        inputs
    }
}

#[test]
fn a_folder_made_beside_absent_inputs_keeps_both_snapshots_equal() {
    let absent = Absent::new();
    let before = absent.snapshot();
    fs::create_dir_all(absent.root().join("target/debug")).unwrap();
    fs::write(
        absent.bin.path().join("unrelated"),
        "a tool that updated itself",
    )
    .unwrap();
    let after = absent.snapshot();
    before
        .verify_verdict_unchanged(&after, &BTreeSet::new())
        .unwrap();
}

#[test]
fn an_absent_config_that_appears_is_a_change() {
    let absent = Absent::new();
    let before = absent.snapshot();
    fs::write(absent.root().join("fastgate.local.toml"), "").unwrap();
    assert!(
        before
            .verify_verdict_unchanged(&absent.snapshot(), &BTreeSet::new())
            .is_err()
    );
}

#[test]
fn a_tool_that_appears_earlier_on_the_search_path_is_a_change() {
    let absent = Absent::new();
    let before = absent.snapshot();
    std::os::unix::fs::symlink("/bin/sh", absent.bin.path().join("sh")).unwrap();
    assert!(
        before
            .verify_verdict_unchanged(&absent.snapshot(), &BTreeSet::new())
            .is_err()
    );
}
