//! A folder that takes no write.

use super::*;
use std::os::unix::fs::PermissionsExt;

/// A return that cannot be written leaves the memory charged with no one to free it, so this
/// process stops, even once the table can be written again.
#[test]
fn a_return_that_cannot_be_written_stops_this_process() {
    let (dir, _run, turns) = turns(4 * GIB);
    let case = turns
        .launch(("a", 0), ANY, (GIB, None))
        .unwrap()
        .expect("free");
    let Some(ended) = without_writes(&dir, &turns, || case.end()) else {
        return;
    };
    let why = ended.expect_err("the return was not written");
    assert!(why.contains("could not be given back"), "{why}");
    assert_eq!(
        turns.waits("a slot"),
        Err(why),
        "every later wait of it ends"
    );
}

pub(crate) fn without_writes<T>(
    dir: &tempfile::TempDir,
    turns: &Turns,
    change: impl FnOnce() -> T,
) -> Option<T> {
    let disk = turns.store.folder.path().to_owned();
    let memory = dir.path().join(disk.file_name().expect("a name"));
    let set = |mode| {
        for folder in [&disk, &memory] {
            std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).expect("set");
        }
    };
    set(0o500);
    let probe = |folder: &std::path::PathBuf| std::fs::write(folder.join("probe"), b"").is_ok();
    let writable = probe(&disk) || probe(&memory);
    // An account that ignores permissions cannot stage this failure.
    let answer = change();
    set(0o700);
    (!writable).then_some(answer)
}
