//! Whether a program uses a file below a folder: it has one open or in its memory, was started from
//! one, or works there. On Linux the kernel says so of every program of this user. Windows moves no
//! folder in which a file is open. Elsewhere nothing tells it cheaply, so there only the locks and
//! the age of a folder count.

use std::path::Path;

#[cfg(target_os = "linux")]
pub fn below(dir: &Path) -> bool {
    let entries = |path: &Path| std::fs::read_dir(path).into_iter().flatten().flatten();
    let Ok(dir) = crate::path::canonical(dir) else {
        return false;
    };
    // Nothing of this can be read of another user's program.
    entries(Path::new("/proc"))
        .filter(|entry| entry.file_name().as_encoded_bytes()[0].is_ascii_digit())
        .any(|program| {
            let program = program.path();
            let open = entries(&program.join("fd")).map(|file| file.path());
            let mut links = ["exe", "cwd"]
                .map(|it| program.join(it))
                .into_iter()
                .chain(open);
            links.any(|link| std::fs::read_link(link).is_ok_and(|to| to.starts_with(&dir)))
                || maps(&program, &dir)
        })
}

/// Whether the memory of `program` holds a file below `dir`, such as a library it loaded and closed.
#[cfg(target_os = "linux")]
fn maps(program: &Path, dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let maps = std::fs::read(program.join("maps")).unwrap_or_default();
    // The path ends a line, and nothing before it holds a slash.
    maps.split(|&byte| byte == b'\n').any(|line| {
        let path = line.iter().position(|&byte| byte == b'/');
        path.is_some_and(|at| Path::new(std::ffi::OsStr::from_bytes(&line[at..])).starts_with(dir))
    })
}

#[cfg(not(target_os = "linux"))]
pub fn below(_: &Path) -> bool {
    false
}
