//! Whether a program has a file below a folder open. On Linux the kernel names the files of every
//! program of this user. Windows moves no folder in which a file is open. Elsewhere nothing tells
//! it cheaply, so there only the locks and the age of a folder count.

use std::path::Path;

#[cfg(target_os = "linux")]
pub fn below(dir: &Path) -> bool {
    let entries = |path: &Path| std::fs::read_dir(path).into_iter().flatten().flatten();
    let Ok(dir) = crate::path::canonical(dir) else {
        return false;
    };
    // The descriptors of another user's program cannot be read.
    entries(Path::new("/proc"))
        .filter(|entry| entry.file_name().as_encoded_bytes()[0].is_ascii_digit())
        .flat_map(|program| entries(&program.path().join("fd")))
        .any(|file| std::fs::read_link(file.path()).is_ok_and(|file| file.starts_with(&dir)))
}

#[cfg(not(target_os = "linux"))]
pub fn below(_: &Path) -> bool {
    false
}
