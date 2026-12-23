use super::*;

/// The folder of a run on the disk, and one that stands for its memory.
struct Run {
    _dir: tempfile::TempDir,
    folder: Folder,
    memory: PathBuf,
}

impl Run {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("a folder");
        let folder = Folder::claim(&dir.path().join("run")).expect("the run's folder");
        let memory = dir.path().join("memory");
        std::fs::create_dir(&memory).expect("a folder for memory");
        Self {
            _dir: dir,
            folder,
            memory,
        }
    }

    fn open(&self, memory: bool) -> Result<(Store, bool), String> {
        Store::open(Place {
            run: &self.folder,
            memory: memory.then_some(self.memory.as_path()),
        })
    }

    /// The store of the process that makes the table.
    fn made(&self, memory: bool) -> Store {
        let (store, new) = self.open(memory).expect("made");
        assert!(new);
        store
    }

    /// The store of a process that comes later, and has memory of its own.
    fn joined(&self) -> Store {
        let (store, new) = self.open(true).expect("joined");
        assert!(!new);
        store
    }

    /// Whether a table lies on the disk, and whether one lies in memory.
    fn tables(&self) -> (bool, bool) {
        let of = |folder: &Path| folder.join(FOLDER).join(TABLE).exists();
        (of(self.folder.path()), of(&self.memory))
    }
}

fn write(store: &Store, text: &str) {
    store.lock().unwrap().write(text.as_bytes()).unwrap();
}

fn read(store: &Store) -> Option<String> {
    let bytes = store.lock().unwrap().read().unwrap()?;
    Some(String::from_utf8(bytes).expect("text"))
}

#[test]
fn the_table_lies_in_memory_for_every_process() {
    let run = Run::new();
    let maker = run.made(true);
    write(&maker, "one");
    let other = run.joined();
    assert_eq!(read(&other).as_deref(), Some("one"));
    write(&other, "two");
    assert_eq!(read(&maker).as_deref(), Some("two"));
    assert_eq!(run.tables(), (false, true));
}

#[test]
fn without_memory_the_table_lies_on_the_disk() {
    let run = Run::new();
    let maker = run.made(false);
    write(&maker, "one");
    // One that has memory still takes the table that is there.
    let other = run.joined();
    write(&other, "two");
    assert_eq!(read(&maker).as_deref(), Some("two"));
    assert_eq!(run.tables(), (true, false));
}

#[test]
fn a_memory_that_takes_no_folder_leaves_the_table_on_the_disk() {
    let run = Run::new();
    std::fs::remove_dir(&run.memory).expect("no memory");
    write(&run.made(true), "one");
    assert_eq!(read(&run.joined()).as_deref(), Some("one"));
    assert_eq!(run.tables(), (true, false));
}

/// Every process follows the move, also one that opened the table before it, and none goes back.
#[cfg(unix)]
#[test]
fn a_table_that_memory_has_no_room_for_moves_to_the_disk_for_everyone() {
    use std::os::unix::fs::PermissionsExt;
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

/// A table that is gone was other processes' too, so nobody starts a new one.
#[test]
fn a_table_that_is_gone_is_an_error_for_everyone() {
    let run = Run::new();
    let maker = run.made(true);
    write(&maker, "one");
    std::fs::remove_dir_all(run.memory.join(FOLDER)).expect("the memory is gone");
    assert!(maker.lock().unwrap().read().is_err());
    let why = run.open(true).expect_err("nothing to join");
    assert!(why.contains("the run's memory table is missing"), "{why}");
    assert_eq!(run.tables(), (false, false));
}

/// The threads of a process wait for each other and not at the file, which still keeps other
/// processes out.
#[test]
fn one_process_waits_at_the_file_with_one_thread_only() {
    let run = Run::new();
    let maker = run.made(true);
    let view = run.joined();
    let held = maker.lock().unwrap();
    assert!(view.inside.try_lock().is_err(), "it waits before the file");
    let other = || open_lock_file(&view.folder.path().join(LOCK)).expect("the lock's file");
    assert!(other().try_lock().is_err(), "another process waits at it");
    drop(held);
    assert!(view.inside.try_lock().is_ok());
    assert!(other().try_lock().is_ok());
}
