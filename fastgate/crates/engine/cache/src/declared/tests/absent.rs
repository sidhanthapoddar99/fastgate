//! An optional program counts by its own path. A new file or folder beside it leaves the two
//! snapshots equal. The program appearing is a change.

use super::*;
use std::ffi::OsString;

/// An optional program in the checkout and a search path that starts in an empty folder outside.
struct Absent {
    fixture: Fixture,
    bin: tempfile::TempDir,
    search: OsString,
}

impl Absent {
    fn new() -> Self {
        let fixture = Fixture::new("", "always", Some("test.sh"));
        fs::create_dir(fixture.project.root.join("bin")).unwrap();
        let bin = tempfile::tempdir().unwrap();
        let folders = [bin.path(), Path::new("/usr/bin"), Path::new("/bin")];
        let search = std::env::join_paths(folders).unwrap();
        Self {
            fixture,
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
            search: &self.search,
            around: Around {
                programs: &["sh", "bin/optional"],
                own: true,
                ..Around::default()
            },
            ..self.fixture.request(self.root(), &tools)
        };
        let inputs = keyed(&request, &Derived::default()).unwrap();
        let candidate = self.bin.path().join("sh");
        for absent in [Path::new("bin/optional"), &candidate] {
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
    fs::create_dir(absent.root().join("bin/debug")).unwrap();
    fs::write(
        absent.bin.path().join("unrelated"),
        "a tool that updated itself",
    )
    .unwrap();
    let after = absent.snapshot();
    verified(&before, &after, None).unwrap();
}

#[test]
fn an_optional_program_that_appears_at_its_named_path_is_a_change() {
    use std::os::unix::fs::PermissionsExt;

    let absent = Absent::new();
    let before = absent.snapshot();
    let tool = absent.root().join("bin/optional");
    fs::write(&tool, "#!/bin/sh\n").unwrap();
    fs::set_permissions(tool, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(verified(&before, &absent.snapshot(), None).is_err());
}

#[test]
fn a_tool_that_appears_earlier_on_the_search_path_is_a_change() {
    let absent = Absent::new();
    let before = absent.snapshot();
    std::os::unix::fs::symlink("/bin/sh", absent.bin.path().join("sh")).unwrap();
    assert!(verified(&before, &absent.snapshot(), None).is_err());
}
