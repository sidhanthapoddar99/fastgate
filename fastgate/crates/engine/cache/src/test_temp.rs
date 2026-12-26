//! Temporary folders for the tests, named by their resolved path.

/// A fresh temporary folder whose path has every link resolved. Git and the product name a
/// checkout and the programs in it by their resolved folders, so a fixture whose folder sits behind
/// a link, such as macOS's `/var`, which leads to `/private/var`, would ask about one file by a
/// second spelling.
pub(crate) fn tempdir() -> tempfile::TempDir {
    let base = std::env::temp_dir();
    let base = fastgate_base::path::canonical(&base).expect("the temporary folder resolves");
    tempfile::tempdir_in(base).expect("a temporary folder")
}

/// Windows distinguishes links to folders from links to files even when removing the link.
pub(crate) fn remove_folder_link(path: &std::path::Path) {
    #[cfg(windows)]
    std::fs::remove_dir(path).expect("remove folder link");
    #[cfg(unix)]
    std::fs::remove_file(path).expect("remove folder link");
}
