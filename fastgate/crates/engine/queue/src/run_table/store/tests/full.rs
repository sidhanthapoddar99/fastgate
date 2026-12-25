//! A folder in memory that takes no more.

use super::*;
use std::os::unix::fs::PermissionsExt;

/// Every process follows the move, also one that opened the table before it, and none goes back.
#[test]
fn a_table_that_memory_has_no_room_for_moves_to_the_disk_for_everyone() {
    let run = Run::new();
    let maker = run.made(true);
    let early = run.joined();
    write(&maker, "one");
    let folder = run.memory.join(FOLDER);
    let set = |mode| {
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).expect("set");
    };
    set(0o500);
    // An account that ignores permissions cannot stage this failure.
    let ignored = std::fs::write(folder.join("probe"), b"").is_ok();
    if !ignored {
        write(&maker, "two");
    }
    set(0o700);
    if ignored {
        return;
    }
    assert_eq!(read(&early).as_deref(), Some("two"));
    write(&early, "three");
    assert_eq!(read(&maker).as_deref(), Some("three"));
    assert_eq!(read(&run.joined()).as_deref(), Some("three"));
    std::fs::remove_dir_all(&folder).expect("the memory is gone");
    assert_eq!(read(&run.joined()).as_deref(), Some("three"));
}
