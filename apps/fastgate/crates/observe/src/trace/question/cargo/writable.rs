//! A read-write open becomes an input only after the closed trace proves an advisory lock
//! and no writes to that input. The walker still has to prove the retired file and answer.

use super::super::{Kernel, Outcome, Question, plain, start};
use crate::trace::Parsed;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub(in crate::trace::question) const UNCHANGED: &str = "fastgate:unchanged-cargo-open";

#[derive(Default)]
pub(super) struct Writable {
    opened: BTreeMap<PathBuf, bool>,
    orders: BTreeSet<u64>,
    refused: bool,
}

impl Writable {
    pub(super) fn open(&mut self, question: &Question, path: &Path) -> bool {
        if !question.flag("O_RDWR")
            || !question.flags.split('|').all(|flag| {
                matches!(
                    flag,
                    "O_RDWR" | "O_CLOEXEC" | "O_LARGEFILE" | "O_NOFOLLOW" | "O_NONBLOCK"
                )
            })
            || !plain(path)
        {
            return false;
        }
        self.opened.insert(path.to_owned(), false);
        self.orders.insert(question.order);
        true
    }

    pub(super) fn lock(&mut self, path: &Path) {
        if let Some(locked) = self.opened.get_mut(path) {
            *locked = true;
        }
    }

    pub(super) fn mark(&self, questions: &mut [Question]) -> bool {
        if self.refused || self.opened.values().any(|locked| !locked) {
            return false;
        }
        for call in questions {
            if self.orders.contains(&call.order) {
                call.flags.push('|');
                call.flags.push_str(UNCHANGED);
            }
        }
        true
    }

    fn write(&mut self, descriptor: Option<Kernel>, shared_files: bool) {
        // A peer may exchange the descriptor between strace's observation and kernel use.
        self.refused |= shared_files
            || match descriptor {
                Some(Kernel::Path(path) | Kernel::Deleted(path)) => {
                    !plain(&path) || self.opened.contains_key(&path)
                }
                Some(Kernel::Object(object)) => !known_channel(&object),
                _ => true,
            };
    }
}

fn known_channel(object: &str) -> bool {
    ["pipe:[", "UNIX", "TCP", "UDP", "anon_inode:[eventfd]"]
        .iter()
        .any(|prefix| object.starts_with(prefix))
}

/// Consumes descriptor-only writes from the bounded stream without retaining payload bytes.
pub(in crate::trace::question) fn observe(
    trace: &mut Parsed,
    name: &str,
    args: &[&str],
    result: &str,
    shared_files: bool,
) -> Option<Option<()>> {
    let descriptor = match name {
        "write" | "writev" | "pwrite64" | "pwritev" | "pwritev2" | "sendfile" | "sendfile64" => 0,
        "splice" | "copy_file_range" => 2,
        "mmap" | "mmap2" => 4,
        _ => return Some(None),
    };
    let Some(cargo) = trace.questions.as_mut()?.cargo.as_mut() else {
        return Some(None);
    };
    if cargo.writable.opened.is_empty() || !Outcome::parse(result)?.is_ok() {
        return Some(Some(()));
    }
    let writes = if descriptor == 4 {
        // Even a read-only shared mapping can acquire write access after it is mapped.
        let flags = args.get(3)?;
        flags.contains("MAP_SHARED") && !flags.contains("MAP_ANON")
    } else {
        result.parse::<u64>().ok()? > 0
    };
    if writes {
        cargo
            .writable
            .write(start::named(args.get(descriptor)?), shared_files);
    }
    Some(Some(()))
}
