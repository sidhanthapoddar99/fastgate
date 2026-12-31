use super::{Folder, Gap, Table, WatchKey, entry_type, register};
use crate::observe::Observed;
use rustix::fs::inotify::{self, CreateFlags, ReadFlags};
use std::{fs, io, path::Path};

fn folder(path: &Path) -> Folder {
    Folder {
        came: None,
        path: path.to_owned(),
        files: Default::default(),
        dirs: Default::default(),
        listed: false,
        listed_children: Default::default(),
    }
}

#[test]
fn a_shared_descriptor_is_ambiguous_only_on_a_wide_watch() {
    let dir = tempfile::tempdir().unwrap();
    let fd = inotify::init(CreateFlags::CLOEXEC).unwrap();
    for wide in [false, true] {
        let mut table = Table::default();
        table.wide = wide;
        let mut gaps = vec![];
        assert!(register(&fd, folder(dir.path()), &mut table, &mut gaps));
        assert!(!register(&fd, folder(dir.path()), &mut table, &mut gaps));
        assert_eq!(gaps.len(), usize::from(wide));
        assert_eq!(table.folders.len(), 1);
    }
}

#[test]
fn removal_and_unmount_break_coverage_even_without_a_filename() {
    for flag in [
        ReadFlags::IGNORED,
        ReadFlags::UNMOUNT,
        ReadFlags::DELETE_SELF,
        ReadFlags::MOVE_SELF,
    ] {
        let mut table = Table::default();
        table.wide = true;
        table
            .folders
            .insert(WatchKey { queue: 0, wd: 7 }, folder(Path::new("fixtures")));
        table.record(0, 7, flag, None);
        let mut observed = Observed::default();
        table.conclude(&mut observed);
        assert!(
            matches!(&observed.gaps[..], [Gap::Folder { folder, .. }] if folder == Path::new("fixtures"))
        );
    }
}

#[test]
fn an_unknown_entry_type_is_a_gap_and_a_readable_sibling_still_counts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    let mut gaps = vec![];
    let err = Err(io::Error::from(io::ErrorKind::PermissionDenied));
    assert!(entry_type(err, path, true, &mut gaps).is_none());
    fs::write(path.join("input"), "data").unwrap();
    let sibling = fs::read_dir(path).unwrap().next().unwrap().unwrap();
    assert!(
        entry_type(sibling.file_type(), path, true, &mut gaps)
            .unwrap()
            .is_file()
    );
    assert!(matches!(&gaps[..], [Gap::Folder { folder, .. }] if folder == path));
}
