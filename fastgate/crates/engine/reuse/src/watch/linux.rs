mod order;
mod tree;
use super::Reads;
use fastgate_base::path::checkout_label;
pub use tree::shallow;

const MAX_PATHS: usize = 65_536;
use fastgate_base::fs::{file, inspect::Identity};
use rustix::fd::OwnedFd;
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use std::collections::{BTreeMap, BTreeSet};
use std::mem::MaybeUninit;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

type Opens = std::sync::OnceLock<Result<BTreeSet<PathBuf>, String>>;

/// One kernel queue per running target. An unaccounted open, loss of a watch
/// or queue overflow vetoes storage.
pub struct Watch {
    fd: OwnedFd,
    shallow: Vec<String>,
    before_build: Opens,
    build: Opens,
    order: std::sync::Mutex<order::Order>,
    names: BTreeMap<i32, (PathBuf, Stamp)>,
}

/// A new sibling changes a folder's timestamps without moving its watched children.
#[derive(PartialEq, Eq)]
enum Stamp {
    Folder(file::FileId),
    File(Identity),
    // An excluded output can legitimately be rewritten during every run.
    Output,
}

impl Stamp {
    fn read(path: &Path, folder: bool) -> Result<Self, String> {
        let meta = std::fs::symlink_metadata(path).map_err(|why| why.to_string())?;
        if folder && meta.is_dir() {
            return Ok(Self::Folder(file::id_from_metadata(&meta)));
        }
        if !folder && meta.is_file() && meta.nlink() == 1 {
            return Ok(Self::File(Identity::from(&meta)));
        }
        Err("expected a plain folder or a regular file without links".into())
    }

    fn flags(&self) -> WatchFlags {
        let events = match self {
            Self::Folder(_) => {
                WatchFlags::ONLYDIR | WatchFlags::MOVE_SELF | WatchFlags::DELETE_SELF
            }
            Self::File(_) => WatchFlags::ALL_EVENTS,
            Self::Output => order::flags(),
        };
        // MASK_CREATE refuses two different names for one watch descriptor.
        events | WatchFlags::DONT_FOLLOW | WatchFlags::MASK_CREATE
    }
}

impl Watch {
    pub fn unwatched(&self) -> &[String] {
        &self.shallow
    }

    pub fn observe(
        root: &Path,
        paths: &[String],
        ignored: &[PathBuf],
        before: &mut dyn FnMut(&Path, u64),
    ) -> Result<Self, String> {
        if paths.len() > MAX_PATHS || fastgate_base::forbidden(root) {
            return Err("cannot watch this boundary list".into());
        }
        let real = fastgate_base::path::canonical(root).map_err(|why| why.to_string())?;
        if real.as_os_str() != root.as_os_str() {
            return Err("the project path for boundary has a link or an alias".into());
        }
        let flags = CreateFlags::CLOEXEC | CreateFlags::NONBLOCK;
        let mut watch = Self {
            fd: inotify::init(flags).map_err(|why| format!("cannot watch boundary: {why}"))?,
            names: BTreeMap::new(),
            shallow: Vec::new(),
            before_build: Opens::new(),
            build: Opens::new(),
            order: Default::default(),
        };
        let mut folders = BTreeSet::new();
        for name in paths {
            if name.len() >= 4096
                || !checkout_label(name)
                || fastgate_base::forbidden(Path::new(name))
            {
                return Err("invalid path in boundary".into());
            }
            let path = root.join(name);
            let parents: Vec<_> = path.ancestors().skip(1).collect();
            for parent in parents.into_iter().rev() {
                if folders.insert(parent.to_owned()) {
                    watch.add(parent, true, name)?;
                }
            }
            if path.is_dir() {
                watch.add_tree(&path, name, before)?;
            } else if ignored
                .binary_search_by(|p| p.as_path().cmp(Path::new(name)))
                .is_ok()
            {
                if let Ok(meta) = path.symlink_metadata()
                    && meta.is_file()
                {
                    before(&path, meta.len());
                }
                watch.output(&path, name, false)?;
            } else {
                watch.add(&path, false, name)?;
            }
        }
        Ok(watch)
    }

    fn add(&mut self, path: &Path, folder: bool, name: &str) -> Result<(), String> {
        // A list of a thousand unrelated deep paths must not exhaust a user's watch pool.
        if self.names.len() >= 4 * MAX_PATHS {
            return Err(format!("too many folders to watch `{name}` in boundary"));
        }
        let failed = |why: String| format!("cannot watch `{name}` in boundary: {why}");
        let stamp = Stamp::read(path, folder).map_err(failed)?;
        let id = inotify::add_watch(&self.fd, path, stamp.flags())
            .map_err(|why| failed(why.to_string()))?;
        if Stamp::read(path, folder).map_err(failed)? != stamp {
            return Err(failed("the path changed while installing its watch".into()));
        }
        if self.names.insert(id, (path.to_owned(), stamp)).is_some() {
            return Err(failed("two paths share a watch".into()));
        }
        Ok(())
    }

    fn opened(&self) -> Result<BTreeSet<PathBuf>, String> {
        let mut opened = BTreeSet::new();
        self.drain(&mut opened)?;
        Ok(opened)
    }

    /// Keep setup and prerequisite steps outside the compiler exemption.
    pub fn begin_build(&self) {
        self.before_build.get_or_init(|| self.opened());
    }

    /// A single target may compile other packages before starting any tests.
    /// Drain once at that point. The same file opened later still vetoes a pass.
    pub fn end_build(&self, peers: &[PathBuf]) {
        if peers.is_empty() {
            return;
        }
        self.build.get_or_init(|| {
            let mut opened = self.opened()?;
            if !opened.is_empty() {
                for path in peers {
                    if let Ok(peer) = fastgate_base::path::canonical(path) {
                        opened.remove(&peer);
                    }
                }
            }
            Ok(opened)
        });
    }

    /// Check the paths before draining the queue so a change during verification counts too.
    pub fn reads(self) -> Result<Reads, String> {
        for (path, stamp) in self.names.values() {
            if matches!(stamp, Stamp::Output) {
                continue;
            }
            let current = Stamp::read(path, matches!(stamp, Stamp::Folder(_)));
            if current.as_ref().ok() != Some(stamp) {
                return Err(format!("boundary path `{}` changed", path.display()));
            }
        }
        let mut opened = self.opened()?;
        for phase in [self.before_build, self.build] {
            if let Some(earlier) = phase.into_inner() {
                opened.extend(earlier?);
            }
        }
        let order = self
            .order
            .into_inner()
            .map_err(|_| "could not verify file order")?;
        let (generated, rewritten) = order.outputs();
        Ok(Reads {
            paths: opened,
            generated,
            rewritten,
        })
    }

    fn drain(&self, opened: &mut BTreeSet<PathBuf>) -> Result<(), String> {
        let mut order = self
            .order
            .lock()
            .map_err(|_| "could not verify file order")?;
        let mut buffer = [MaybeUninit::uninit(); 512];
        let mut events = inotify::Reader::new(&self.fd, &mut buffer);
        let reads = ReadFlags::OPEN | ReadFlags::ACCESS | ReadFlags::CLOSE_NOWRITE;
        // A compiler can open many files more than once. One unknown event or
        // more queued events than we can check makes the whole result unusable.
        for _ in 0..65_536 {
            let event = match events.next() {
                Err(rustix::io::Errno::AGAIN) => return Ok(()),
                Err(why) => return Err(format!("could not check boundary: {why}")),
                Ok(event) => event,
            };
            // A parent can be opened by our own inventory of another lane.
            // Only file opens contradict a declaration about file contents.
            if event.events().contains(ReadFlags::ISDIR)
                && (reads | ReadFlags::ISDIR).contains(event.events())
            {
                continue;
            }
            let Some((path, stamp)) = self.names.get(&event.wd()) else {
                return Err(self.reason(event.wd(), event.events()));
            };
            let leaf = event.file_name().map(|name| {
                use std::os::unix::ffi::OsStrExt;
                path.join(std::ffi::OsStr::from_bytes(name.to_bytes()))
            });
            let path = leaf.as_ref().unwrap_or(path);
            if matches!(stamp, Stamp::Output) {
                if leaf.is_some()
                    && path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .is_some_and(fastgate_base::fs::own_output::private_name)
                {
                    continue;
                }
                if !order.record(path, event.events())? {
                    continue;
                }
            } else if !reads.contains(event.events()) {
                return Err(self.reason(event.wd(), event.events()));
            }
            opened.insert(path.clone());
        }
        Err("too many events to verify the boundary".into())
    }

    fn reason(&self, id: i32, events: ReadFlags) -> String {
        if events.contains(ReadFlags::QUEUE_OVERFLOW) {
            return "the boundary event queue overflowed".into();
        }
        let Some((path, _)) = self.names.get(&id) else {
            return "an unknown boundary watch reported an event".into();
        };
        format!("boundary contradicted at `{}` ({events:?})", path.display())
    }
}

#[cfg(test)]
#[test]
fn unplaced_events_and_overflow_are_faults() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("data"), "test").unwrap();
    let mut watch = Watch::start(dir.path(), &["data".into()]).unwrap();
    assert!(
        watch
            .reason(-1, ReadFlags::QUEUE_OVERFLOW)
            .contains("overflow")
    );
    watch.names.clear();
    std::fs::read(dir.path().join("data")).unwrap();
    assert!(watch.finish().unwrap_err().contains("unknown"));
}

#[cfg(test)]
#[test]
fn a_lost_file_watch_cannot_pass_for_no_event() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("data"), "test").unwrap();
    let watch = Watch::start(dir.path(), &["data".into()]).unwrap();
    let file = watch
        .names
        .iter()
        .find(|(_, (_, stamp))| matches!(stamp, Stamp::File(_)));
    inotify::remove_watch(&watch.fd, *file.unwrap().0).unwrap();
    assert!(watch.finish().unwrap_err().contains("data"));
}

#[cfg(test)]
#[test]
fn losing_an_output_watch_is_never_proof_of_write_order() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("generated");
    std::fs::create_dir(&output).unwrap();
    let watch = Watch::start(dir.path(), &["generated".into()]).unwrap();
    let file = output.join("types");
    std::fs::write(&file, "header").unwrap();
    let id = watch
        .names
        .iter()
        .find(|(_, (_, stamp))| matches!(stamp, Stamp::Output))
        .unwrap()
        .0;
    inotify::remove_watch(&watch.fd, *id).unwrap();
    std::fs::read(file).unwrap();
    assert!(watch.reads().unwrap_err().contains("generated"));
}
