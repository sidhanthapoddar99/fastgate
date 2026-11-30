//! Bind native inventory paths to the identity of the file and every link used to reach it.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};
use std::ffi::OsString;
use std::fs::Metadata;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

const MAX_FILES: usize = 20_000;
const MAX_PATH_BYTES: usize = 4 * 1024 * 1024;
const MAX_LINKS: usize = 40;

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct FileReceipt(BTreeMap<String, [u8; 32]>);

impl FileReceipt {
    pub fn take<'a>(paths: impl IntoIterator<Item = &'a str>) -> io::Result<Self> {
        let mut receipt = Self::default();
        let mut bytes = 0;
        for name in paths {
            bytes += name.len();
            if bytes > MAX_PATH_BYTES || receipt.0.len() >= MAX_FILES {
                return Err(invalid("too many native inputs to verify"));
            }
            if !receipt.0.contains_key(name) {
                receipt
                    .0
                    .insert(name.to_owned(), identify(Path::new(name))?);
            }
        }
        Ok(receipt)
    }

    pub fn verify(&self) -> io::Result<()> {
        if self.0.len() > MAX_FILES
            || self.0.keys().map(String::len).sum::<usize>() > MAX_PATH_BYTES
        {
            return Err(invalid("too many native inputs to verify"));
        }
        for (name, stamp) in &self.0 {
            if identify(Path::new(name))? != *stamp {
                return Err(invalid("a native input changed after it was observed"));
            }
        }
        Ok(())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Receipts from checks running in parallel, accumulated without replacing an earlier observation.
#[derive(Default)]
pub struct FileReceipts(Mutex<FileReceipt>);

impl FileReceipts {
    pub fn add(&self, receipt: FileReceipt) -> io::Result<()> {
        let mut all = self
            .0
            .lock()
            .map_err(|_| invalid("native input receipts were interrupted"))?;
        if receipt
            .0
            .iter()
            .any(|(name, stamp)| all.0.get(name).is_some_and(|first| first != stamp))
        {
            return Err(invalid(
                "native checks observed different versions of one input",
            ));
        }
        if all.0.len().saturating_add(receipt.0.len()) > MAX_FILES
            || all
                .0
                .keys()
                .chain(receipt.0.keys())
                .map(String::len)
                .sum::<usize>()
                > MAX_PATH_BYTES
        {
            return Err(invalid("too many native inputs to verify"));
        }
        all.0.extend(receipt.0);
        Ok(())
    }

    pub fn finish(self) -> io::Result<FileReceipt> {
        self.0
            .into_inner()
            .map_err(|_| invalid("native input receipts were interrupted"))
    }
}

fn identify(name: &Path) -> io::Result<[u8; 32]> {
    if !name.is_absolute()
        || name.as_os_str().len() > 4096
        || name.components().any(|part| part == Component::ParentDir)
    {
        return Err(invalid("an invalid native input path"));
    }
    let mut at = PathBuf::from("/");
    let mut remaining: VecDeque<_> = parts(name).collect();
    let mut digest = Sha256::new();
    let mut links = 0;
    while let Some(part) = remaining.pop_front() {
        if part == ".." {
            at.pop();
            continue;
        }
        at.push(part);
        let metadata = at.symlink_metadata()?;
        digest.update(metadata.dev().to_le_bytes());
        digest.update(metadata.ino().to_le_bytes());
        digest.update(metadata.mode().to_le_bytes());
        if metadata.is_symlink() {
            links += 1;
            if links > MAX_LINKS {
                return Err(invalid("too many links in a native input path"));
            }
            let target = at.read_link()?;
            if stamp(&metadata) != stamp(&at.symlink_metadata()?) {
                return Err(invalid("a native input link changed during resolution"));
            }
            for number in stamp(&metadata) {
                digest.update(number.to_le_bytes());
            }
            let bytes = target.as_os_str().as_encoded_bytes();
            digest.update(bytes.len().to_le_bytes());
            digest.update(bytes);
            at.pop();
            if target.is_absolute() {
                at = PathBuf::from("/");
            }
            for part in parts(&target).rev() {
                remaining.push_front(part);
            }
        } else if remaining.is_empty() && metadata.is_file() {
            for number in stamp(&metadata) {
                digest.update(number.to_le_bytes());
            }
            return Ok(digest.finalize().into());
        } else if !metadata.is_dir() {
            return Err(invalid("a native input is not a regular file"));
        }
    }
    Err(invalid("a native input did not resolve to a regular file"))
}

fn parts(path: &Path) -> impl DoubleEndedIterator<Item = OsString> + '_ {
    path.components().filter_map(|part| match part {
        Component::Normal(s) => Some(s.to_owned()),
        Component::ParentDir => Some("..".into()),
        _ => None,
    })
}

fn stamp(meta: &Metadata) -> [u64; 8] {
    [
        meta.dev(),
        meta.ino(),
        u64::from(meta.mode()),
        meta.size(),
        meta.mtime() as u64,
        meta.mtime_nsec() as u64,
        meta.ctime() as u64,
        meta.ctime_nsec() as u64,
    ]
}

fn invalid(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}
