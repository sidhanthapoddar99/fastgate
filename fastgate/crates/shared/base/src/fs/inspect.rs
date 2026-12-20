//! Check inputs have plain directory ancestors and a regular file at the last component.

use super::file::{self, FileId};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs::{File, Metadata, symlink_metadata};
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};

/// Inspects a project-relative path without following any component that is a link.
/// A missing component is the absence of the input. All other failures name the requested path.
pub fn metadata(root: &Path, relative: &Path) -> io::Result<Option<Metadata>> {
    let mut path = root.to_path_buf();
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        match part {
            Component::CurDir => continue,
            Component::Normal(name) => path.push(name),
            _ => return Err(io::Error::other("path escapes the project")),
        }
        let entry = match symlink_metadata(&path) {
            Ok(entry) => entry,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        if parts.peek().is_none() {
            return Ok(Some(entry));
        }
        if !entry.is_dir() {
            return Err(io::Error::other(
                "an ancestor is a link or is not a directory",
            ));
        }
    }
    Err(io::Error::other("expected a path within the project"))
}

/// The native filesystem root and remaining path, including a Windows volume prefix.
pub fn split_absolute(path: &Path) -> io::Result<(&Path, &Path)> {
    let root = path
        .ancestors()
        .last()
        .filter(|root| root.is_absolute())
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "expected an absolute path"))?;
    let relative = path.strip_prefix(root).map_err(io::Error::other)?;
    Ok((root, relative))
}

/// The most links an absolute path may pass through, as the kernels allow.
const MAX_LINKS: usize = 40;

/// Inspect an absolute path without following a link in an ancestor, except one that only the
/// system can change: a link in a folder that root owns and no one else may write, such as `/bin`
/// on Linux or `/var` and `/tmp` on macOS. Such a link leads to the same folder on every read, as
/// a plain folder does. The last component is never followed.
pub fn absolute(path: &Path) -> io::Result<Option<Metadata>> {
    walk(path).map(|walked| walked.entry)
}

/// `path` with each ancestor link that only the system can change replaced by where it leads, as
/// [`absolute`] walks it, so an opener that refuses every link can open it. Any other link in an
/// ancestor is an error. The last component is left as it is.
pub fn system_resolved(path: &Path) -> io::Result<PathBuf> {
    walk(path).map(|walked| walked.path)
}

/// An absolute path as [`absolute`] walks it.
struct Walked {
    /// The path with the system's ancestor links resolved, and the parts below a missing one.
    path: PathBuf,
    /// The last component, unfollowed, or none when a component is missing.
    entry: Option<Metadata>,
}

fn walk(path: &Path) -> io::Result<Walked> {
    let (root, relative) = split_absolute(path)?;
    let mut at = root.to_path_buf();
    let mut remaining = parts(relative)?;
    let mut links = 0;
    while let Some(part) = remaining.pop_front() {
        if part == ".." {
            at.pop();
            continue;
        }
        at.push(&part);
        let entry = match symlink_metadata(&at) {
            Ok(entry) => entry,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                at.extend(remaining.iter().filter(|part| *part != ".."));
                return Ok(Walked::at(at, None));
            }
            Err(e) => return Err(e),
        };
        if remaining.is_empty() {
            return Ok(Walked::at(at, Some(entry)));
        }
        if entry.is_dir() {
            continue;
        }
        if !entry.is_symlink() || links == MAX_LINKS || !fixed_by_the_system(&at)? {
            return Err(io::Error::other(
                "an ancestor is a link or is not a directory",
            ));
        }
        links += 1;
        follow(&mut at, &mut remaining)?;
    }
    // The path had no parts, or its last was `..`: the folder reached is the entry.
    let entry = symlink_metadata(&at)?;
    Ok(Walked::at(at, Some(entry)))
}

impl Walked {
    fn at(path: PathBuf, entry: Option<Metadata>) -> Self {
        Self { path, entry }
    }
}

/// The parts of an absolute path below its root, in order. Every part before a `..` is a folder
/// or a system link already resolved when the walk reaches it, so `..` leaves the folder reached,
/// as the kernel does.
fn parts(relative: &Path) -> io::Result<VecDeque<OsString>> {
    let mut parts = VecDeque::new();
    for part in relative.components() {
        match part {
            Component::CurDir => {}
            Component::Normal(name) => parts.push_back(name.to_os_string()),
            Component::ParentDir => parts.push_back("..".into()),
            _ => return Err(io::Error::other("expected an absolute path")),
        }
    }
    Ok(parts)
}

/// Replace the link `at` with the path it holds: `at` becomes the folder its target starts from,
/// and the target's parts go before the parts still to walk, each checked as they are.
fn follow(at: &mut PathBuf, remaining: &mut VecDeque<OsString>) -> io::Result<()> {
    let target = std::fs::read_link(&*at)?;
    at.pop();
    if target.is_absolute() {
        *at = split_absolute(&target)?.0.to_path_buf();
    }
    for part in target.components().rev() {
        match part {
            Component::Normal(name) => remaining.push_front(name.to_os_string()),
            Component::ParentDir => remaining.push_front("..".into()),
            _ => {}
        }
    }
    Ok(())
}

/// Whether only root can replace the link `at`: its folder, already reached without an unfixed
/// link, belongs to root and grants no one else write. A Windows link is never taken as fixed.
fn fixed_by_the_system(at: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let folder = symlink_metadata(at.parent().unwrap_or(at))?;
        Ok(folder.is_dir() && folder.uid() == 0 && folder.mode() & 0o022 == 0)
    }
    #[cfg(not(unix))]
    {
        let _ = at;
        Ok(false)
    }
}

/// Refuses every existing input that is a link, directory, pipe, socket, or device.
pub fn regular(root: &Path, relative: &Path) -> io::Result<bool> {
    match metadata(root, relative)? {
        Some(entry) if entry.is_file() => Ok(true),
        Some(_) => Err(io::Error::other(
            "expected a regular file without symbolic links",
        )),
        None => Ok(false),
    }
}

/// File identity, length, and available change times.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Identity {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: Option<(i64, i64)>,
    mode: u32,
}

impl Identity {
    fn new(meta: &Metadata, id: FileId) -> Self {
        Self {
            device: id.device,
            inode: id.inode,
            size: meta.len(),
            modified: file::modified(meta),
            changed: file::changed(meta),
            mode: file::attributes(meta),
        }
    }

    /// Read the revision of an open handle.
    pub fn from_file(file: &File) -> io::Result<Self> {
        Ok(Self::new(&file.metadata()?, file::id_from_file(file)?))
    }

    /// Read the revision represented by the final path component.
    pub fn from_path(path: &Path, meta: &Metadata) -> io::Result<Self> {
        #[cfg(unix)]
        {
            let _ = path;
            Ok(Self::from(meta))
        }
        #[cfg(windows)]
        {
            let _ = meta;
            Self::from_file(&file::open_windows(path, false, false)?)
        }
    }

    /// The revision of the plain file at `path`. `None` for anything else, a link included, and for
    /// a file that cannot be read.
    pub fn of_plain_file(path: &Path) -> Option<Self> {
        let meta = std::fs::symlink_metadata(path).ok()?;
        meta.is_file().then(|| Self::from_path(path, &meta).ok())?
    }

    pub const fn device(&self) -> u64 {
        self.device
    }

    pub const fn inode(&self) -> u64 {
        self.inode
    }

    pub const fn size(&self) -> u64 {
        self.size
    }

    pub const fn modified(&self) -> (i64, i64) {
        self.modified
    }

    pub const fn changed(&self) -> Option<(i64, i64)> {
        self.changed
    }

    pub const fn mode(&self) -> u32 {
        self.mode
    }

    pub const fn from_parts(
        device: u64,
        inode: u64,
        size: u64,
        modified: (i64, i64),
        changed: Option<(i64, i64)>,
        mode: u32,
    ) -> Self {
        Self {
            device,
            inode,
            size,
            modified,
            changed,
            mode,
        }
    }
}

#[cfg(unix)]
impl From<&Metadata> for Identity {
    fn from(meta: &Metadata) -> Self {
        Self::new(meta, file::id_from_metadata(meta))
    }
}

pub fn identity(root: &Path, relative: &Path) -> io::Result<Option<Identity>> {
    match metadata(root, relative)? {
        Some(entry) if entry.is_file() => {
            Identity::from_path(&root.join(relative), &entry).map(Some)
        }
        Some(_) => Err(io::Error::other(
            "expected a regular file without symbolic links",
        )),
        None => Ok(None),
    }
}

/// Directory identity stays stable when an unrelated sibling is created or removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryIdentity(FileId);

/// Record the identities of the directories that lead to selected files.
pub fn directories<'a>(
    root: &Path,
    paths: impl IntoIterator<Item = &'a String>,
) -> io::Result<std::collections::BTreeMap<String, Option<DirectoryIdentity>>> {
    let mut dirs = std::collections::BTreeSet::new();
    for path in paths {
        let full = root.join(path);
        for dir in full
            .ancestors()
            .skip(1)
            .take_while(|dir| dir.starts_with(root))
        {
            if !dirs.insert(dir.to_path_buf()) {
                break;
            }
        }
    }
    dirs.into_iter()
        .map(|dir| {
            let stamp = match symlink_metadata(&dir) {
                Ok(meta) if meta.is_dir() => {
                    Some(DirectoryIdentity(file::id_with_metadata(&dir, &meta)?))
                }
                Ok(_) => {
                    return Err(io::Error::other(
                        "a project input directory is not a plain directory",
                    ));
                }
                Err(e) if e.kind() == ErrorKind::NotFound => None,
                Err(e) => return Err(e),
            };
            let path = dir.strip_prefix(root).unwrap_or(&dir).display().to_string();
            Ok((
                if path.is_empty() {
                    ".".to_owned()
                } else {
                    path
                },
                stamp,
            ))
        })
        .collect()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A link the system put in `/`, such as `/bin` on Linux or `/var` on macOS, leads to the same
    /// folder for every user, so an absolute path through it is read where it leads.
    #[cfg(unix)]
    #[test]
    fn an_absolute_path_follows_a_link_only_root_can_change() {
        let Some(through) = file_behind_a_root_link() else {
            return;
        };
        assert!(fixed_by_the_system(through.parent().expect("its link")).expect("its folder"));
        let found = absolute(&through).expect("through a system link");
        let found = found.expect("present");
        assert!(found.is_file(), "{}", through.display());
        let real = std::fs::canonicalize(&through).expect("real");
        let real_entry = std::fs::symlink_metadata(&real).expect("real entry");
        let id = |path: &Path, entry: &Metadata| file::id_with_metadata(path, entry).expect("id");
        assert_eq!(id(&through, &found), id(&real, &real_entry));
        let missing = through.with_file_name("no such entry here");
        assert!(absolute(&missing).expect("absent").is_none());
    }

    /// A link in a folder its user can write may be pointed elsewhere between two reads, so an
    /// absolute path through it is still refused. The folder grants its group write, so the case
    /// holds even for a test run as root.
    #[cfg(unix)]
    #[test]
    fn an_absolute_path_refuses_a_link_its_user_can_change() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp");
        let root = std::fs::canonicalize(dir.path()).expect("real temp");
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o770)).expect("mode");
        std::fs::create_dir(root.join("real")).expect("dir");
        std::fs::write(root.join("real/f"), "x").expect("file");
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).expect("link");
        assert!(!fixed_by_the_system(&root.join("link")).expect("its folder"));
        assert!(absolute(&root.join("real/f")).expect("plain").is_some());
        assert!(absolute(&root.join("link/f")).is_err());
        assert!(absolute(&root.join("link/../real/f")).is_err());
        let back = absolute(&root.join("real/../real/f")).expect("a parent step");
        assert!(back.is_some_and(|entry| entry.is_file()));
        let up = absolute(&root.join("real/..")).expect("ends on a parent step");
        assert!(up.is_some_and(|entry| entry.is_dir()));
        std::os::unix::fs::symlink("real", root.join("relative")).expect("link");
        assert!(absolute(&root.join("relative/f")).is_err());
    }

    /// A regular file, never a link, inside the first entry of `/` that is a link to a folder. macOS
    /// always has one (`/var` and `/etc`), and so does a Linux with a merged `/usr` (`/bin`). A
    /// system without one says so, because the case cannot be checked there.
    #[cfg(unix)]
    fn file_behind_a_root_link() -> Option<std::path::PathBuf> {
        let links = std::fs::read_dir("/").expect("the root folder").flatten();
        let found = links
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_symlink()))
            .find_map(|link| {
                let inside = std::fs::read_dir(link.path()).ok()?.flatten();
                let file = inside
                    .into_iter()
                    .find(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))?;
                Some(Path::new("/").join(link.file_name()).join(file.file_name()))
            });
        if found.is_none() {
            assert!(!cfg!(target_os = "macos"), "macOS links /var and /etc in /");
            eprintln!("no link in / leads to a folder that holds a file: not checked here");
        }
        found
    }

    #[test]
    fn a_link_in_any_component_is_refused_and_a_missing_one_is_absent() {
        let dir = tempfile::tempdir().expect("temp");
        let root = dir.path();
        std::fs::create_dir(root.join("real")).expect("dir");
        std::fs::write(root.join("real/f"), "x").expect("file");
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).expect("link");
        assert!(regular(root, Path::new("real/f")).expect("regular"));
        assert!(!regular(root, Path::new("real/none")).expect("absent"));
        assert!(
            metadata(root, Path::new("none/f"))
                .expect("absent")
                .is_none()
        );
        assert!(regular(root, Path::new("link/f")).is_err());
        assert!(regular(root, Path::new("real")).is_err());
        assert!(metadata(root, Path::new("../x")).is_err());
        assert!(absolute(&root.join("real/f")).expect("abs").is_some());
    }

    #[test]
    fn an_identity_changes_when_the_file_is_replaced() {
        let dir = tempfile::tempdir().expect("temp");
        let root = dir.path();
        std::fs::write(root.join("f"), "one").expect("file");
        let before = identity(root, Path::new("f"))
            .expect("read")
            .expect("there");
        std::fs::write(root.join("g"), "two!").expect("file");
        std::fs::rename(root.join("g"), root.join("f")).expect("replace");
        let after = identity(root, Path::new("f"))
            .expect("read")
            .expect("there");
        assert_ne!(before, after);
        let opened = File::open(root.join("f")).expect("open");
        assert_eq!(Identity::from_file(&opened).expect("identity"), after);
        let dirs = directories(root, [&"f".to_owned()]).expect("dirs");
        assert!(dirs.get(".").is_some_and(Option::is_some));
    }
}
