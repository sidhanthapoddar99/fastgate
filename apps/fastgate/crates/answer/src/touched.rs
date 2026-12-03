//! Every name this thread handed the kernel to open or to stamp, kept in test builds only, so a
//! test sees each lookup the crate makes rather than inferring it from what was returned.

use std::cell::RefCell;

thread_local! {
    static NAMES: RefCell<Vec<Vec<u8>>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn record(name: &[u8]) {
    NAMES.with_borrow_mut(|names| names.push(name.to_vec()));
}

/// The names recorded on this thread since the last call.
pub(crate) fn take() -> Vec<Vec<u8>> {
    NAMES.take()
}

#[cfg(test)]
mod tests {
    use super::take;
    use crate::{LastLink, NoLease, Root, stat_pass};
    use fastgate_tree::forbidden;
    use rustix::fs::{CWD, FileType, Mode, mknodat};
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt, os::unix::fs::symlink, path::Path};

    /// A `.env` FIFO reached directly and through two links. Opening it with `O_PATH` or
    /// `O_NONBLOCK` would not block, so only the names the kernel was given show it was never
    /// looked up.
    #[test]
    fn a_forbidden_name_never_reaches_the_kernel() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        mknodat(CWD, base.join(".env"), FileType::Fifo, Mode::RUSR, 0).unwrap();
        symlink(".env", base.join("config")).unwrap();
        symlink("config", base.join("nested")).unwrap();
        let root = Root::pin(&base).unwrap();
        take();

        root.resolve(Path::new("nested"), LastLink::Follow);
        root.resolve(Path::new("./.env"), LastLink::Stop);
        let _ = root.read(Path::new(".env"), &NoLease);
        let _ = root.read(Path::new("config"), &NoLease);
        let _ = root.stat(Path::new(".env"));
        let _ = root.link(Path::new("config"));
        let _ = stat_pass(&root, &[".env", "config"], 1);

        let names = take();
        for seen in [&b"nested"[..], b"config", b"."] {
            assert!(names.iter().any(|name| name == seen), "{names:?}");
        }
        let reached: Vec<_> = names
            .iter()
            .filter(|name| forbidden(Path::new(OsStr::from_bytes(name))))
            .collect();
        assert!(reached.is_empty(), "forbidden names looked up: {reached:?}");
    }
}
