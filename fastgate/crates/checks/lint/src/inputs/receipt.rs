//! Bind native inventory paths to the identity of the file and every link used to reach it.

use super::recent::{Ancestors, Roots, Trees, Window, at, changed};
pub use super::recent::{LeftOut, failed_at};
use fastgate_base::fs::{file, inspect};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::fs::Metadata;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

const MAX_FILES: usize = 20_000;
const MAX_PATH_BYTES: usize = 4 * 1024 * 1024;
pub(super) const MAX_LINKS: usize = 40;

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct FileReceipt {
    files: BTreeMap<String, Stamp>,
    roots: Roots,
    ancestors: Ancestors,
    window: Option<Window>,
    /// What the window said, from the first check of it: whether it met a FIFO. That check comes
    /// once every tool has ended and before any pass is kept, and anything added after it drops
    /// the answer.
    answer: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
enum Kind {
    File,
    Directory,
    Missing,
}

#[derive(Debug, Deserialize, Serialize)]
struct Stamp {
    kind: Kind,
    /// The path's links, and the identity, mode, owner, size and write time of the file they lead
    /// to.
    digest: [u8; 32],
    changed: (i64, i64),
    /// The folder that holds the file. It moves when the file is put aside, even for a moment.
    folder: Option<[u64; 9]>,
    /// Whether it was a regular file with other names too.
    linked: bool,
}

impl Stamp {
    /// Whether `now` is the same input. A package manager links one stored file into every
    /// checkout, which moves the file's change time and no other fact here, so that alone is no
    /// change while the file has other names. Bytes written in place by a writer that then puts
    /// the old write time back slip through when they are as many as before, and so does a new
    /// access list.
    fn same(&self, now: &Self) -> bool {
        (self.kind, self.digest) == (now.kind, now.digest)
            && (self.changed == now.changed || now.linked && self.folder == now.folder)
    }
}

impl FileReceipt {
    pub fn take<'a>(paths: impl IntoIterator<Item = &'a str>) -> io::Result<Self> {
        Self::take_paths(paths, [], [])
    }

    pub(crate) fn take_paths<'a>(
        files: impl IntoIterator<Item = &'a str>,
        directories: impl IntoIterator<Item = &'a str>,
        missing: impl IntoIterator<Item = &'a str>,
    ) -> io::Result<Self> {
        let mut receipt = Self::default();
        let mut bytes = 0;
        for (name, kind) in files
            .into_iter()
            .map(|name| (name, Kind::File))
            .chain(directories.into_iter().map(|name| (name, Kind::Directory)))
            .chain(missing.into_iter().map(|name| (name, Kind::Missing)))
        {
            bytes += name.len();
            if bytes > MAX_PATH_BYTES || receipt.files.len() >= MAX_FILES {
                return Err(invalid("too many native inputs to verify"));
            }
            if !receipt.files.contains_key(name) {
                let stamp = identify(Path::new(name), kind)?;
                receipt.files.insert(name.to_owned(), stamp);
            }
        }
        Ok(receipt)
    }

    /// Compares every input with its stamp. The error names the first that changed or cannot be
    /// read.
    pub fn verify(&self) -> io::Result<()> {
        if self.files.len() > MAX_FILES
            || self.files.keys().map(String::len).sum::<usize>() > MAX_PATH_BYTES
        {
            return Err(invalid("too many native inputs to verify"));
        }
        for (name, stamp) in &self.files {
            let path = Path::new(name);
            if !stamp.same(&at(path, identify(path, stamp.kind))?) {
                return at(
                    path,
                    Err(changed("a native input changed after it was observed")),
                );
            }
        }
        Ok(())
    }

    pub fn has_window(&self) -> bool {
        self.window.is_some()
    }

    /// Checks the scan window the first time, and answers from that check after, so one command
    /// scans its tree once. The first call comes once every tool has ended, before a pass is kept.
    pub fn verify_window(&mut self) -> io::Result<bool> {
        if let Some(fifo) = self.answer {
            return Ok(fifo);
        }
        let fifo = self.window_has_fifo()?;
        self.answer = self.window.is_some().then_some(fifo);
        Ok(fifo)
    }

    /// Checks the scan window now, however long after the check. Incidental FIFOs prevent a tool
    /// from sharing its invocation with another rung.
    pub fn window_has_fifo(&self) -> io::Result<bool> {
        if let Some(window) = &self.window {
            let trees = Trees::of(&self.roots);
            self.ancestors.verify(window, &trees)?;
            return window.verify(&self.roots, &trees);
        }
        Ok(false)
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.window.is_none()
    }

    /// One digest of every bound name with its kind, identity and change time.
    pub(crate) fn digest(&self) -> [u8; 32] {
        let mut digest = Sha256::new();
        digest.update(self.files.len().to_le_bytes());
        for (name, stamp) in &self.files {
            digest.update(name.len().to_le_bytes());
            digest.update(name.as_bytes());
            digest.update([stamp.kind as u8]);
            digest.update(stamp.digest);
            digest.update(stamp.changed.0.to_le_bytes());
            digest.update(stamp.changed.1.to_le_bytes());
        }
        digest.finalize().into()
    }
}

/// Two observations of one input, by the change time each of them saw. Checks that run side by side
/// can hand theirs over in either order.
fn in_order<'a>(one: &'a Stamp, other: &'a Stamp) -> (&'a Stamp, &'a Stamp) {
    match one.changed <= other.changed {
        true => (one, other),
        false => (other, one),
    }
}

/// Receipts from checks running in parallel, accumulated without replacing an earlier observation,
/// and the versions their tools gave while the scan window watched.
#[derive(Default)]
pub struct FileReceipts {
    all: Mutex<FileReceipt>,
    versions: Mutex<BTreeMap<[u8; 32], String>>,
}

impl FileReceipts {
    /// Starts the one scan window of a command over the checkout at `root`, which leaves out
    /// what `left_out` names.
    pub fn start_scan(
        &self,
        root: &Path,
        threads: usize,
        left_out: LeftOut,
        closed_scratch: impl FnOnce() -> BTreeSet<PathBuf>,
    ) -> io::Result<()> {
        let mut roots = Roots::default();
        roots.tree(root.to_owned());
        let mut ancestors = Ancestors::default();
        ancestors.record(&roots)?;
        let window = Window::start(threads, left_out)?;
        roots.closed_scratch = closed_scratch();
        self.add(FileReceipt {
            roots,
            ancestors,
            window: Some(window),
            ..FileReceipt::default()
        })
    }

    pub(crate) fn observe_roots(&self, roots: Roots) -> io::Result<()> {
        let mut all = self
            .all
            .lock()
            .map_err(|_| invalid("native input receipts were interrupted"))?;
        all.answer = None;
        all.ancestors.record(&roots)?;
        all.roots.add(roots);
        Ok(())
    }

    pub fn add(&self, receipt: FileReceipt) -> io::Result<()> {
        let mut all = self
            .all
            .lock()
            .map_err(|_| invalid("native input receipts were interrupted"))?;
        if receipt.files.iter().any(|(name, stamp)| {
            let known = all.files.get(name);
            known.is_some_and(|known| {
                let (first, then) = in_order(known, stamp);
                !first.same(then)
            })
        }) {
            return Err(invalid(
                "native checks observed different versions of one input",
            ));
        }
        if all.files.len().saturating_add(receipt.files.len()) > MAX_FILES
            || all
                .files
                .keys()
                .chain(receipt.files.keys())
                .map(String::len)
                .sum::<usize>()
                > MAX_PATH_BYTES
        {
            return Err(invalid("too many native inputs to verify"));
        }
        if all.window.is_some() && receipt.window.is_some() {
            return Err(invalid("native checks supplied two scan windows"));
        }
        // A window's answer covers only what its check saw, so it holds only over nothing before.
        let first = all.is_empty() && all.roots.is_empty();
        all.answer = receipt.answer.filter(|_| first);
        if let Some(window) = receipt.window {
            all.window = Some(window);
        }
        all.ancestors.add(receipt.ancestors)?;
        all.roots.add(receipt.roots);
        for (name, stamp) in receipt.files {
            // The earlier observation asks more of the file as it stands at the end.
            match all.files.get(&name) {
                Some(known) if known.changed <= stamp.changed => (),
                _ => drop(all.files.insert(name, stamp)),
            }
        }
        Ok(())
    }

    /// Runs `check` over everything gathered so far.
    pub fn check<T>(&self, check: impl FnOnce(&mut FileReceipt) -> T) -> io::Result<T> {
        let mut all = self
            .all
            .lock()
            .map_err(|_| invalid("native input receipts were interrupted"))?;
        Ok(check(&mut all))
    }

    pub fn finish(self) -> io::Result<FileReceipt> {
        self.all
            .into_inner()
            .map_err(|_| invalid("native input receipts were interrupted"))
    }

    /// The version an earlier check of this command was given by the probe `key` names. None
    /// before the scan window starts, because the window is what catches a change, during the
    /// command, to a file the version comes from that no launch receipt binds, such as a Python
    /// package's own version module.
    pub(crate) fn seen_version(&self, key: &[u8; 32]) -> Option<String> {
        if !self.all.lock().is_ok_and(|all| all.window.is_some()) {
            return None;
        }
        self.versions.lock().ok()?.get(key).cloned()
    }

    /// Keeps the version the probe `key` names gave, while the scan window runs.
    pub(crate) fn keep_version(&self, key: [u8; 32], version: &str) {
        if self.all.lock().is_ok_and(|all| all.window.is_some())
            && let Ok(mut versions) = self.versions.lock()
        {
            versions.insert(key, version.to_owned());
        }
    }
}

fn identify(name: &Path, kind: Kind) -> io::Result<Stamp> {
    if !name.is_absolute()
        || name.as_os_str().len() > 4096
        || name.components().any(|part| part == Component::ParentDir)
    {
        return Err(invalid("an invalid native input path"));
    }
    let mut at = inspect::split_absolute(name)?.0.to_path_buf();
    let mut remaining: VecDeque<_> = parts(name).collect();
    let mut digest = Sha256::new();
    let mut links = 0;
    while let Some(part) = remaining.pop_front() {
        if part == ".." {
            at.pop();
            continue;
        }
        at.push(part);
        let metadata = match at.symlink_metadata() {
            Ok(metadata) => metadata,
            Err(error) if kind == Kind::Missing && error.kind() == io::ErrorKind::NotFound => {
                digest.update(at.as_os_str().as_encoded_bytes());
                return Ok(Stamp {
                    kind,
                    digest: digest.finalize().into(),
                    changed: (0, 0),
                    folder: None,
                    linked: false,
                });
            }
            Err(error) => return Err(error),
        };
        let id = file::id_with_metadata(&at, &metadata)?;
        digest.update(id.device.to_le_bytes());
        digest.update(id.inode.to_le_bytes());
        digest.update(file::attributes(&metadata).to_le_bytes());
        if metadata.is_symlink() {
            links += 1;
            if links > MAX_LINKS {
                return Err(invalid("too many links in a native input path"));
            }
            let target = at.read_link()?;
            let before = state(&at, &metadata)?;
            if before != state(&at, &at.symlink_metadata()?)? {
                return Err(invalid("a native input link changed during resolution"));
            }
            for number in before {
                digest.update(number.to_le_bytes());
            }
            let bytes = target.as_os_str().as_encoded_bytes();
            digest.update(bytes.len().to_le_bytes());
            digest.update(bytes);
            at.pop();
            if target.is_absolute() {
                at = inspect::split_absolute(&target)?.0.to_path_buf();
            }
            for part in parts(&target).rev() {
                remaining.push_front(part);
            }
        } else if remaining.is_empty() {
            if !(kind == Kind::File && metadata.is_file()
                || kind == Kind::Directory && metadata.is_dir())
            {
                return Err(invalid("a native input has the wrong file type"));
            }
            for number in facts(&at, &metadata)? {
                digest.update(number.to_le_bytes());
            }
            let folder = match at.parent().filter(|_| kind == Kind::File) {
                Some(folder) => Some(state(folder, &folder.symlink_metadata()?)?),
                None => None,
            };
            return Ok(Stamp {
                kind,
                digest: digest.finalize().into(),
                changed: changed_at(&metadata),
                folder,
                linked: file::has_other_names(&metadata),
            });
        } else if !metadata.is_dir() {
            return Err(invalid("a native input is not a regular file"));
        }
    }
    Err(invalid("a native input did not resolve to a regular file"))
}

pub(super) fn parts(path: &Path) -> impl DoubleEndedIterator<Item = OsString> + '_ {
    path.components().filter_map(|part| match part {
        Component::Normal(s) => Some(s.to_owned()),
        Component::ParentDir => Some("..".into()),
        _ => None,
    })
}

fn changed_at(meta: &Metadata) -> (i64, i64) {
    file::changed(meta).unwrap_or_default()
}

/// What identifies a file and its state, with its change time.
fn state(path: &Path, meta: &Metadata) -> io::Result<[u64; 9]> {
    let [a, b, c, d, e, f, g] = facts(path, meta)?;
    let (seconds, nanos) = changed_at(meta);
    Ok([a, b, c, d, e, f, g, seconds as u64, nanos as u64])
}

/// What identifies a file and its state, but its change time.
fn facts(path: &Path, meta: &Metadata) -> io::Result<[u64; 7]> {
    let id = file::id_with_metadata(path, meta)?;
    let modified = file::modified(meta);
    let (user, group) = file::owner(meta);
    Ok([
        id.device,
        id.inode,
        u64::from(file::attributes(meta)),
        u64::from(user) << 32 | u64::from(group),
        meta.len(),
        modified.0 as u64,
        modified.1 as u64,
    ])
}

fn invalid(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_input_that_changed_or_went_missing_is_named() {
        let dir = tempfile::tempdir().unwrap();
        // Resolved, because a receipt takes only paths that hold no `..`.
        let root = fastgate_base::path::canonical(dir.path()).unwrap();
        let path = |name: &str| root.join(name).to_str().unwrap().to_owned();
        let (kept, moved) = (path("kept.d.ts"), path("moved.d.ts"));
        for file in [&kept, &moved] {
            std::fs::write(file, "one").unwrap();
        }
        let receipt = FileReceipt::take([kept.as_str(), moved.as_str()]).unwrap();
        receipt.verify().unwrap();

        std::fs::write(&moved, "another").unwrap();
        let why = receipt.verify().unwrap_err();
        assert_eq!(failed_at(&why), Some(Path::new(&moved)));
        assert_eq!(why.kind(), io::ErrorKind::InvalidData);
        let said = format!("{moved}: a native input changed after it was observed");
        assert_eq!(why.to_string(), said);

        std::fs::remove_file(&moved).unwrap();
        let why = receipt.verify().unwrap_err();
        assert_eq!(failed_at(&why), Some(Path::new(&moved)));
    }
    /// A package's file and the folder of another checkout beside it.
    #[cfg(unix)]
    fn package() -> (tempfile::TempDir, PathBuf, String) {
        let dir = tempfile::tempdir().unwrap();
        let root = fastgate_base::path::canonical(dir.path()).unwrap();
        let file = root.join("package/index.d.ts");
        std::fs::create_dir(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "one").unwrap();
        let name = file.to_str().unwrap().to_owned();
        (dir, root, name)
    }

    /// Runs `change` until the change time of `file` moves, because the clock behind it is coarse.
    #[cfg(unix)]
    fn until_it_shows(file: &str, mut change: impl FnMut(usize)) {
        let time = || file::changed(&Path::new(file).symlink_metadata().unwrap());
        let before = time();
        for round in 0..5_000 {
            change(round);
            if time() != before {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("the change never showed");
    }

    #[cfg(unix)]
    fn link_elsewhere(root: &Path, file: &str) {
        until_it_shows(file, |round| {
            std::fs::hard_link(file, root.join(format!("copy-{round}"))).unwrap();
        });
    }

    #[cfg(unix)]
    #[test]
    fn a_link_another_checkout_makes_to_an_input_is_no_change() {
        let (_dir, root, file) = package();
        let first = FileReceipt::take([file.as_str()]).unwrap();
        link_elsewhere(&root, &file);
        first.verify().unwrap();

        // Two checks of one command, with the link made between them.
        let next = FileReceipt::take([file.as_str()]).unwrap();
        for (one, other) in [(&first, &next), (&next, &first)] {
            let receipts = FileReceipts::default();
            for receipt in [one, other] {
                let sent = serde_json::to_vec(receipt).unwrap();
                receipts
                    .add(serde_json::from_slice(&sent).unwrap())
                    .unwrap();
            }
            receipts.finish().unwrap().verify().unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_input_moved_away_and_put_back_is_still_a_change() {
        let (_dir, root, file) = package();
        link_elsewhere(&root, &file);
        let receipt = FileReceipt::take([file.as_str()]).unwrap();
        until_it_shows(&file, |_| {
            std::fs::rename(&file, root.join("aside")).unwrap();
            std::fs::write(&file, "two").unwrap();
            std::fs::rename(root.join("aside"), &file).unwrap();
        });
        assert!(receipt.verify().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn two_observations_keep_the_refusal_of_a_file_left_with_one_name_in_either_order() {
        let (_dir, root, file) = package();
        let copy = root.join("copy");
        std::fs::hard_link(&file, &copy).unwrap();
        let take = || FileReceipt::take([file.as_str()]).unwrap();
        let (linked, also_linked) = (take(), take());
        until_it_shows(&file, |_| {
            std::fs::remove_file(&copy).unwrap();
            std::fs::hard_link(&file, &copy).unwrap();
        });
        std::fs::remove_file(&copy).unwrap();
        assert!(linked.verify().is_err());
        for order in [[linked, take()], [take(), also_linked]] {
            let receipts = FileReceipts::default();
            let added = order.into_iter().try_for_each(|next| receipts.add(next));
            assert!(added.is_err() || receipts.finish().unwrap().verify().is_err());
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_facts_of_an_input_hold_its_owner() {
        let (_dir, _root, file) = package();
        let meta = Path::new(&file).metadata().unwrap();
        let (user, group) = file::owner(&meta);
        let owner = u64::from(user) << 32 | u64::from(group);
        assert_eq!(facts(Path::new(&file), &meta).unwrap()[3], owner);
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_input_given_to_another_group_is_still_a_change() {
        use std::os::unix::fs::MetadataExt;
        let (_dir, root, file) = package();
        let group = || Path::new(&file).metadata().unwrap().gid();
        let own = group();
        let groups = rustix::process::getgroups().unwrap();
        let Some(&other) = groups.iter().find(|group| group.as_raw() != own) else {
            // An account with one group cannot give a file to another.
            return;
        };
        link_elsewhere(&root, &file);
        let receipt = FileReceipt::take([file.as_str()]).unwrap();
        rustix::fs::chown(file.as_str(), None, Some(other)).unwrap();
        assert_ne!(group(), own);
        assert!(receipt.verify().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_input_with_another_size_mode_time_or_file_is_still_a_change() {
        use std::os::unix::fs::PermissionsExt;
        type Change = fn(&Path, &Path);
        let changes: [(&str, Change); 4] = [
            ("an edit in place", |file, _| {
                let time = || file.metadata().unwrap().modified().unwrap();
                let before = time();
                while time() == before {
                    std::fs::write(file, "two").unwrap();
                }
            }),
            ("another size under the old time", |file, _| {
                let time = file.metadata().unwrap().modified().unwrap();
                std::fs::write(file, "longer").unwrap();
                let file = std::fs::File::options().write(true).open(file).unwrap();
                file.set_modified(time).unwrap();
            }),
            ("another mode", |file, _| {
                std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o700)).unwrap();
            }),
            ("another file with the same time", |file, root| {
                let time = file.metadata().unwrap().modified().unwrap();
                let other = root.join("other");
                std::fs::write(&other, "two").unwrap();
                let open = std::fs::File::options().write(true).open(&other).unwrap();
                open.set_modified(time).unwrap();
                std::fs::hard_link(&other, root.join("other-too")).unwrap();
                std::fs::rename(other, file).unwrap();
            }),
        ];
        for (name, change) in changes {
            let (_dir, root, file) = package();
            let receipt = FileReceipt::take([file.as_str()]).unwrap();
            link_elsewhere(&root, &file);
            change(Path::new(&file), &root);
            assert!(receipt.verify().is_err(), "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_moved_change_time_on_an_input_with_one_name_is_still_a_change() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, _root, file) = package();
        let mode = Path::new(&file).metadata().unwrap().permissions().mode();
        let receipt = FileReceipt::take([file.as_str()]).unwrap();
        until_it_shows(&file, |_| {
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
        });
        assert!(receipt.verify().is_err());
    }
}
