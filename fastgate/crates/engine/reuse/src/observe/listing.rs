//! Raw directory listings collected once per run by the coordinator and checked by each worker
//! against each folder's change time before skipping `read_dir`.

use super::Marker;

/// Maximum encoded size for a watch listing file, enforced before writing and before reading.
pub const MAX_BYTES: usize = 32 << 20;

#[cfg(target_os = "linux")]
mod platform {
    use std::{
        collections::{HashMap, HashSet, VecDeque},
        ffi::OsString,
        fs, io,
        os::unix::{
            ffi::{OsStrExt, OsStringExt},
            fs::MetadataExt,
        },
        path::{Path, PathBuf},
    };

    use super::{MAX_BYTES, Marker};

    const MAGIC: &[u8] = b"fgwl1";

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(in crate::observe) enum EntryKind {
        File,
        Dir,
        Other,
    }

    impl EntryKind {
        fn to_byte(self) -> u8 {
            match self {
                Self::File => 0,
                Self::Dir => 1,
                Self::Other => 2,
            }
        }

        fn from_byte(byte: u8) -> Option<Self> {
            match byte {
                0 => Some(Self::File),
                1 => Some(Self::Dir),
                2 => Some(Self::Other),
                _ => None,
            }
        }
    }

    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(in crate::observe) struct FolderListing {
        pub(in crate::observe) changed: (i64, i64),
        pub(in crate::observe) entries: Vec<(OsString, EntryKind)>,
    }

    /// Raw directory entries collected once before workers start. Each worker checks a folder's
    /// change time after installing its watch before using these entries, and applies its own
    /// prune rules and cache tag.
    #[derive(Debug, Clone, Default)]
    pub struct Listing {
        before: (i64, i64),
        folders: HashMap<PathBuf, FolderListing>,
    }

    impl Listing {
        /// Lists folders breadth first from `roots`, up to `bound` folders. `prune` skips
        /// subfolders that no recipient needs; `cache` stops descending into marked cache folders
        /// while still recording the marked folder's own entries.
        pub fn collect(
            roots: &[PathBuf],
            prune: &dyn Fn(&Path) -> bool,
            cache: Option<Marker<'_>>,
            bound: usize,
        ) -> Option<Self> {
            if roots.is_empty() || bound == 0 {
                return None;
            }
            let before = crate::observe::linux::before_now();
            let mut queued = HashSet::new();
            let mut queue = VecDeque::new();
            enqueue(roots, &mut queued, &mut queue);
            let mut folders = HashMap::new();
            while let Some(path) = queue.pop_front() {
                if folders.len() >= bound {
                    break;
                }
                let Some((listing, children)) = read_folder(&path, cache) else {
                    continue;
                };
                folders.insert(path, listing);
                for child in children {
                    if !prune(&child) && queued.insert(child.clone()) {
                        queue.push_back(child);
                    }
                }
            }
            (!folders.is_empty()).then_some(Self { before, folders })
        }

        pub fn is_empty(&self) -> bool {
            self.folders.is_empty()
        }

        pub(in crate::observe) fn before(&self) -> (i64, i64) {
            self.before
        }

        pub(in crate::observe) fn get(&self, path: &Path) -> Option<&FolderListing> {
            self.folders.get(path)
        }

        #[cfg(test)]
        pub(in crate::observe) fn set_before(&mut self, before: (i64, i64)) {
            self.before = before;
        }

        /// Encodes this listing into bytes, returning `None` if empty or larger than
        /// [`MAX_BYTES`].
        pub fn to_bytes(&self) -> Option<Vec<u8>> {
            self.to_bytes_bounded(MAX_BYTES)
        }

        /// Encodes this listing into bytes, stopping early if it would exceed `max_bytes`.
        pub fn to_bytes_bounded(&self, max_bytes: usize) -> Option<Vec<u8>> {
            if self.folders.is_empty() {
                return None;
            }
            let mut enc = Encoder::new(max_bytes);
            enc.bytes(MAGIC)?;
            enc.i64(self.before.0)?;
            enc.i64(self.before.1)?;
            enc.len(self.folders.len())?;
            for (path, folder) in &self.folders {
                enc.slice(path.as_os_str().as_bytes())?;
                enc.i64(folder.changed.0)?;
                enc.i64(folder.changed.1)?;
                enc.len(folder.entries.len())?;
                for (name, kind) in &folder.entries {
                    enc.byte(kind.to_byte())?;
                    enc.slice(name.as_bytes())?;
                }
            }
            Some(enc.buf)
        }

        /// Decodes a listing encoded by [`Self::to_bytes`], returning `None` on any damage.
        pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
            let mut dec = Decoder::new(bytes.strip_prefix(MAGIC)?);
            let before = (dec.i64()?, dec.i64()?);
            let count = dec.usize()?;
            let mut folders = HashMap::with_capacity(count.min(4096));
            for _ in 0..count {
                let path = PathBuf::from(OsString::from_vec(dec.slice()?.to_vec()));
                let folder = decode_folder(&mut dec)?;
                folders.insert(path, folder);
            }
            dec.rest.is_empty().then_some(Self { before, folders })
        }
    }

    fn decode_folder(dec: &mut Decoder<'_>) -> Option<FolderListing> {
        let changed = (dec.i64()?, dec.i64()?);
        let entry_count = dec.usize()?;
        let mut entries = Vec::with_capacity(entry_count.min(256));
        for _ in 0..entry_count {
            let kind = EntryKind::from_byte(dec.byte()?)?;
            let name = OsString::from_vec(dec.slice()?.to_vec());
            entries.push((name, kind));
        }
        Some(FolderListing { changed, entries })
    }

    fn enqueue(roots: &[PathBuf], queued: &mut HashSet<PathBuf>, queue: &mut VecDeque<PathBuf>) {
        for root in roots {
            if queued.insert(root.clone()) {
                queue.push_back(root.clone());
            }
        }
    }

    fn read_folder(
        path: &Path,
        cache: Option<Marker<'_>>,
    ) -> Option<(FolderListing, Vec<PathBuf>)> {
        let meta = fs::symlink_metadata(path).ok()?;
        if !meta.is_dir() {
            return None;
        }
        let changed = (meta.ctime(), meta.ctime_nsec());
        let read = fs::read_dir(path).ok()?;
        let (entries, children) = collect_entries(
            path,
            cache,
            read.map(|item| item.map(|entry| (entry.file_name(), entry.file_type()))),
        )?;
        Some((FolderListing { changed, entries }, children))
    }

    type Entries = Vec<(OsString, EntryKind)>;

    fn collect_entries(
        path: &Path,
        cache: Option<Marker<'_>>,
        items: impl IntoIterator<Item = io::Result<(OsString, io::Result<fs::FileType>)>>,
    ) -> Option<(Entries, Vec<PathBuf>)> {
        let mut entries = Vec::new();
        let mut children = Vec::new();
        let mut has_marker = false;
        for item in items {
            let (name, file_type) = item.ok()?;
            let kind = classify(file_type.ok()?);
            if kind == EntryKind::File && cache.is_some_and(|m| name.as_os_str() == m.name) {
                has_marker = true;
            } else if kind == EntryKind::Dir {
                children.push(path.join(&name));
            }
            entries.push((name, kind));
        }
        if has_marker && cache.is_some_and(|m| (m.marks)(path)) {
            children.clear();
        }
        Some((entries, children))
    }

    fn classify(file_type: fs::FileType) -> EntryKind {
        if file_type.is_file() {
            EntryKind::File
        } else if file_type.is_dir() {
            EntryKind::Dir
        } else {
            EntryKind::Other
        }
    }

    struct Encoder {
        buf: Vec<u8>,
        limit: usize,
    }

    impl Encoder {
        fn new(limit: usize) -> Self {
            Self {
                buf: Vec::new(),
                limit,
            }
        }

        fn bytes(&mut self, data: &[u8]) -> Option<()> {
            if self.buf.len().checked_add(data.len())? > self.limit {
                return None;
            }
            self.buf.extend_from_slice(data);
            Some(())
        }

        fn byte(&mut self, value: u8) -> Option<()> {
            self.bytes(&[value])
        }

        fn i64(&mut self, value: i64) -> Option<()> {
            self.bytes(&value.to_le_bytes())
        }

        fn len(&mut self, value: usize) -> Option<()> {
            let n = u32::try_from(value).ok()?;
            self.bytes(&n.to_le_bytes())
        }

        fn slice(&mut self, data: &[u8]) -> Option<()> {
            self.len(data.len())?;
            self.bytes(data)
        }
    }

    struct Decoder<'a> {
        rest: &'a [u8],
    }

    impl<'a> Decoder<'a> {
        fn new(rest: &'a [u8]) -> Self {
            Self { rest }
        }

        fn take(&mut self, n: usize) -> Option<&'a [u8]> {
            let (head, tail) = self.rest.split_at_checked(n)?;
            self.rest = tail;
            Some(head)
        }

        fn byte(&mut self) -> Option<u8> {
            Some(self.take(1)?[0])
        }

        fn i64(&mut self) -> Option<i64> {
            Some(i64::from_le_bytes(self.take(8)?.try_into().ok()?))
        }

        fn usize(&mut self) -> Option<usize> {
            usize::try_from(u32::from_le_bytes(self.take(4)?.try_into().ok()?)).ok()
        }

        fn slice(&mut self) -> Option<&'a [u8]> {
            let len = self.usize()?;
            self.take(len)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn folder_with_unknown_entry_type_is_left_out() {
            let dir = tempfile::tempdir().unwrap();
            fs::write(dir.path().join("good"), "ok").unwrap();
            let good_type = fs::read_dir(dir.path())
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .file_type()
                .unwrap();
            let ok_only = [Ok((OsString::from("good"), Ok(good_type)))];
            let (entries, _) = collect_entries(dir.path(), None, ok_only).expect("valid folder");
            assert_eq!(entries, vec![(OsString::from("good"), EntryKind::File)]);

            let with_unknown = [
                Ok((OsString::from("good"), Ok(good_type))),
                Ok((OsString::from("bad"), Err(io::Error::other("unknown")))),
            ];
            assert!(collect_entries(dir.path(), None, with_unknown).is_none());
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod platform {
    use std::path::{Path, PathBuf};

    use super::Marker;

    /// Raw directory entries collected once before workers start. Unused where no watch exists.
    #[derive(Debug, Clone, Default)]
    pub struct Listing;

    impl Listing {
        pub fn collect(
            _: &[PathBuf],
            _: &dyn Fn(&Path) -> bool,
            _: Option<Marker<'_>>,
            _: usize,
        ) -> Option<Self> {
            None
        }

        pub fn is_empty(&self) -> bool {
            true
        }

        pub fn to_bytes(&self) -> Option<Vec<u8>> {
            None
        }

        pub fn to_bytes_bounded(&self, _: usize) -> Option<Vec<u8>> {
            None
        }

        pub fn from_bytes(_: &[u8]) -> Option<Self> {
            None
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) use platform::EntryKind;
pub use platform::Listing;
