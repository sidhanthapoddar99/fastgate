//! One spelling for a path that a platform can write two ways.
//!
//! On Windows `canonicalize` returns the verbatim form (`\\?\C:\…`), while a path from the user,
//! the environment or a tool has the plain form (`C:\…`). The two forms never compare equal, so
//! every resolved path is kept in the plain form where one exists. Windows also writes `\` between
//! names, while the path glob dialect and Git write `/`. On Unix every helper here returns its
//! input unchanged. A checkout file label is written with `/` on every platform.

mod asked;
pub use asked::AskedPaths;

use std::borrow::Cow;
use std::io;
use std::path::{Component, Path, PathBuf};

/// The ID of the checkout at `workspace`: its path and when its folder was made.
pub fn checkout_id(workspace: &Path) -> Result<[u8; 16], String> {
    use sha2::{Digest, Sha256};
    let made = std::fs::metadata(workspace).and_then(|meta| meta.created());
    let made = made.map_err(|why| format!("the checkout's age cannot be told: {why}"))?;
    let name = format!("{}\0{made:?}", workspace.display());
    Ok(*Sha256::digest(name).first_chunk().expect("a half digest"))
}

/// `path` with every link resolved, in the plain form where one names the same file.
pub fn canonical(path: impl AsRef<Path>) -> io::Result<PathBuf> {
    std::fs::canonicalize(path).map(plain)
}

/// `path` with each `.` dropped and each `..` taking off the name before it, without asking the
/// file system.
pub fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// Maximum symlink hops followed while resolving a path component by component.
const MAX_LINK_HOPS: usize = 40;

/// Outcome of resolving a path component by component while enforcing [`crate::forbidden`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuardedPath {
    /// Resolved safely without crossing any forbidden component or link target.
    Safe(PathBuf),
    /// An existing directory/parent returned `PermissionDenied` or `NotADirectory` before any
    /// forbidden component, so an ordinary shell cannot search or execute through this entry.
    Unsearchable,
    /// Crosses a forbidden component or symlink target, symlink loop, I/O error, or ambiguous `..`
    /// traversal after a missing or unsearchable component.
    Blocked,
}

impl GuardedPath {
    fn safe(self) -> Option<PathBuf> {
        match self {
            Self::Safe(resolved) => Some(resolved),
            Self::Unsearchable | Self::Blocked => None,
        }
    }
}

/// What stands at one path when its last name is not followed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Absent,
    /// A folder above it cannot be searched, or is no folder.
    Unsearchable,
    /// A link, and what it says.
    Link(PathBuf),
    Other,
    /// Nobody can tell.
    Unknown,
}

impl Part {
    fn at(path: &Path) -> Self {
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                std::fs::read_link(path).map_or(Self::Unknown, Self::Link)
            }
            Ok(_) => Self::Other,
            Err(e) => match e.kind() {
                io::ErrorKind::NotFound => Self::Absent,
                io::ErrorKind::PermissionDenied | io::ErrorKind::NotADirectory => {
                    Self::Unsearchable
                }
                _ => Self::Unknown,
            },
        }
    }
}

/// Resolves `path` component by component, distinguishing safe paths, unsearchable (`EACCES` /
/// `ENOTDIR`) proven misses, and forbidden or ambiguous paths before stating or opening targets.
pub fn inspect_guarded(path: &Path) -> GuardedPath {
    inspect_with(path, Part::at)
}

/// [`inspect_guarded`], which learns from `at` what stands at each path on the way.
fn inspect_with(path: &Path, at: impl Fn(&Path) -> Part) -> GuardedPath {
    if crate::forbidden(path) {
        return GuardedPath::Blocked;
    }
    let mut pending: Vec<std::ffi::OsString> = Vec::new();
    let mut base = PathBuf::new();
    push_components(path, &mut base, &mut pending);
    let mut hops = 0usize;
    let mut absent_tail = false;
    while let Some(part) = pending.pop() {
        if part == ".." {
            if absent_tail {
                return GuardedPath::Blocked;
            }
            base.pop();
            continue;
        }
        base.push(&part);
        if crate::forbidden(&base) {
            return GuardedPath::Blocked;
        }
        if absent_tail {
            continue;
        }
        match at(&base) {
            Part::Other => {}
            Part::Absent => absent_tail = true,
            Part::Unsearchable => return unsearchable_tail(&mut base, &mut pending),
            Part::Unknown => return GuardedPath::Blocked,
            Part::Link(target) => {
                hops += 1;
                if hops > MAX_LINK_HOPS || crate::forbidden(&target) {
                    return GuardedPath::Blocked;
                }
                base.pop();
                if target.is_absolute() {
                    base.clear();
                }
                push_components(&target, &mut base, &mut pending);
            }
        }
    }
    if crate::forbidden(&base) {
        GuardedPath::Blocked
    } else {
        GuardedPath::Safe(base)
    }
}

fn unsearchable_tail(base: &mut PathBuf, pending: &mut Vec<std::ffi::OsString>) -> GuardedPath {
    while let Some(part) = pending.pop() {
        if part == ".." {
            return GuardedPath::Blocked;
        }
        base.push(&part);
        if crate::forbidden(base) {
            return GuardedPath::Blocked;
        }
    }
    GuardedPath::Unsearchable
}

/// Resolves `path` component by component, returning `Some(resolved)` only for
/// [`GuardedPath::Safe`].
pub fn resolve_guarded(path: &Path) -> Option<PathBuf> {
    inspect_guarded(path).safe()
}

fn push_components(path: &Path, base: &mut PathBuf, pending: &mut Vec<std::ffi::OsString>) {
    let mut rest = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => base.push(p.as_os_str()),
            Component::RootDir => base.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => rest.push(std::ffi::OsString::from("..")),
            Component::Normal(p) => rest.push(p.to_os_string()),
        }
    }
    rest.reverse();
    pending.extend(rest);
}

/// `path` without the Windows verbatim prefix where the plain form names the same file. A path
/// with no such form keeps its prefix.
pub fn plain(path: PathBuf) -> PathBuf {
    plain_on(path, cfg!(windows))
}

/// The UTF-8 text of `path` with the platform's separator written as `/`, borrowing when no
/// separator needs replacing, or `None` for a path that is not UTF-8.
pub fn slashes_cow(path: &Path) -> Option<Cow<'_, str>> {
    let text = path.to_str()?;
    Some(with_slashes(text, std::path::MAIN_SEPARATOR))
}

/// The UTF-8 text of `path` with the platform's separator written as `/`, the separator of the
/// path glob dialect, or `None` for a path that is not UTF-8.
pub fn slashes(path: &Path) -> Option<String> {
    slashes_cow(path).map(Cow::into_owned)
}

/// `word` as a path relative to `root` with `/` between its folders, its `.` components and each
/// `..` with the folder before it removed, or `None` when it names no path under `root`. An
/// absolute word counts when its components start with those of `root`.
pub fn project_path(root: &Path, word: &str) -> Option<String> {
    use std::path::Component;
    let path = Path::new(word);
    let rest = match path.is_absolute() {
        true => path.strip_prefix(root).ok()?,
        false => path,
    };
    let mut parts: Vec<&str> = Vec::new();
    for component in rest.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Whether `file` is a checkout file label: names joined by `/`, none of them empty, `.` or `..`,
/// with no NUL, that the platform reads as plain names. Windows also refuses a `\`, which it
/// reads as a separator, and a `:`, which names a drive or a stream.
pub fn checkout_label(file: &str) -> bool {
    label_on(file, cfg!(windows))
}

fn label_on(file: &str, windows: bool) -> bool {
    !file.is_empty()
        && !file.contains('\0')
        && (!windows || !file.contains(['\\', ':']))
        && file
            .split('/')
            .all(|piece| !matches!(piece, "" | "." | ".."))
        && Path::new(file)
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
}

fn with_slashes(text: &str, separator: char) -> Cow<'_, str> {
    if separator == '/' {
        text.into()
    } else {
        text.replace(separator, "/").into()
    }
}

fn plain_on(path: PathBuf, windows: bool) -> PathBuf {
    if !windows {
        return path;
    }
    let Some(text) = path.to_str() else {
        return path;
    };
    match crate::fs::windows_rules::comparable(text) {
        Cow::Owned(form) if names_survive(&form) => PathBuf::from(form),
        Cow::Borrowed(form) if form != text && names_survive(form) => PathBuf::from(form),
        _ => path,
    }
}

/// Whether Windows reads every name of a plain path as written. It drops a trailing dot or space
/// and reads a device name such as `NUL` or `com1.txt` as the device, but a verbatim path keeps
/// both as ordinary names, so such a path has no plain form.
fn names_survive(form: &str) -> bool {
    const DEVICES: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];
    form.split('\\').skip(1).all(|name| {
        let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
        let numbered = matches!(stem.as_bytes(), [a, b, c, digit]
            if digit.is_ascii_digit()
                && ([*a, *b, *c].eq_ignore_ascii_case(b"COM")
                    || [*a, *b, *c].eq_ignore_ascii_case(b"LPT")));
        !name.ends_with(['.', ' '])
            && !numbered
            && !DEVICES
                .iter()
                .any(|device| stem.eq_ignore_ascii_case(device))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain_windows(text: &str) -> String {
        plain_on(PathBuf::from(text), true)
            .to_str()
            .expect("UTF-8")
            .to_owned()
    }

    #[test]
    fn a_verbatim_drive_or_share_path_takes_its_plain_form_on_windows() {
        assert_eq!(plain_windows(r"\\?\C:\fg\home"), r"C:\fg\home");
        assert_eq!(plain_windows(r"\\?\UNC\host\share\x"), r"\\host\share\x");
        assert_eq!(plain_windows(r"C:\fg\home"), r"C:\fg\home");
    }

    #[test]
    fn a_verbatim_path_whose_names_windows_would_rewrite_keeps_its_prefix() {
        for kept in [
            r"\\?\Volume{0b1c}\x",
            r"\\?\C:\fg\nul",
            r"\\?\C:\fg\Com1.txt",
            r"\\?\C:\fg\aux .log",
            r"\\?\C:\fg\name.",
            r"\\?\C:\fg\name ",
        ] {
            assert_eq!(plain_windows(kept), kept);
        }
        assert_eq!(plain_windows(r"\\?\C:\fg\com10"), r"C:\fg\com10");
        assert_eq!(plain_windows(r"\\?\C:\fg\console"), r"C:\fg\console");
    }

    #[test]
    fn a_checkout_label_is_plain_names_joined_by_slashes() {
        for label in ["a.spec", "cases/example.spec", "x/y/z"] {
            assert!(checkout_label(label), "{label}");
        }
        for not in [
            "", "/abs", "a//b", "a/", "./a", "a/./b", "a/../b", "..", "a\0b",
        ] {
            assert!(!checkout_label(not), "{not:?}");
        }
    }

    #[test]
    fn a_windows_checkout_label_excludes_native_separators_and_stream_names() {
        assert!(label_on("cases/example.spec", true));
        assert!(!label_on(r"cases\example.spec", true));
        assert!(!label_on("cases/example.spec:other", true));
        assert!(label_on("cases/example.spec:other", false));
    }

    #[test]
    fn outside_windows_a_path_is_never_rewritten() {
        let path = PathBuf::from(r"\\?\C:\x");
        assert_eq!(plain_on(path.clone(), false), path);
        assert_eq!(plain(PathBuf::from("/a/b")), PathBuf::from("/a/b"));
    }

    #[test]
    fn the_platform_separator_is_written_as_a_slash() {
        assert_eq!(with_slashes(r"logs\dev\**", '\\'), "logs/dev/**");
        assert_eq!(with_slashes(r"C:\p\gen/**", '\\'), "C:/p/gen/**");
        assert_eq!(with_slashes(r"a\*b", '/'), r"a\*b");
    }

    #[cfg(unix)]
    #[test]
    fn a_unix_path_is_resolved_and_spelled_as_before() {
        let dir = tempfile::tempdir().expect("temp");
        assert_eq!(
            canonical(dir.path()).expect("resolves"),
            dir.path().canonicalize().expect("resolves")
        );
        assert_eq!(slashes(Path::new("/a/b\\c")).as_deref(), Some("/a/b\\c"));
    }

    #[cfg(unix)]
    #[test]
    fn resolve_guarded_rejects_linked_forbidden_parents_and_missing_parent_dotdot() {
        let dir = tempfile::tempdir().expect("temp");
        let secret = dir.path().join(".env.local");
        std::fs::create_dir(&secret).unwrap();
        let benign = dir.path().join("bin");
        crate::fs::link::symlink(&secret, &benign).unwrap();
        assert!(resolve_guarded(&benign.join("tool")).is_none());

        // Missing parent followed by `..` must decline rather than skip link checks on the tail.
        let missing_dotdot = dir.path().join("no-such-dir/../bin/tool");
        assert!(resolve_guarded(&missing_dotdot).is_none());

        // A clean non-existent child beneath an existing safe parent still resolves cleanly.
        let clean = dir.path().join("safe/missing-file");
        assert!(resolve_guarded(&clean).is_some());
    }
}
