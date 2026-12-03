//! Limits directory opens to anchor evidence only when no descriptor read depends on their data.

use super::{Act, Base, Kernel, Outcome, Question, plain, start::named, target};
use crate::trace::Parsed;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub(super) struct Orders(Vec<u64>);

impl Orders {
    pub(super) fn contains(&self, order: u64) -> bool {
        self.0.binary_search(&order).is_ok()
    }

    pub(super) fn retained_bytes(&self) -> Option<usize> {
        self.0.capacity().checked_mul(size_of::<u64>())
    }
}

#[derive(Default)]
pub(super) struct Uses {
    ordinary: BTreeSet<PathBuf>,
    unnamed: bool,
}

pub(super) fn record(trace: &mut Parsed, call: &str, args: &[&str], result: &str) -> Option<()> {
    if !matches!(
        call,
        "fstat" | "fstat64" | "getdents" | "getdents64" | "fchdir"
    ) {
        return Some(());
    }
    if result.starts_with("-1 EBADF ") {
        return Some(());
    }
    let asked = trace.questions.as_mut()?;
    let descriptor = named(args.first()?);
    if let Some(Kernel::Deleted(path)) = &descriptor
        && in_private(path, asked.scratch_evidence.root.as_deref())
    {
        // The walk independently proves that the lease scratch did not import any inode.
        return Some(());
    }
    asked.directories.used(descriptor);
    Some(())
}

impl Uses {
    fn used(&mut self, descriptor: Option<Kernel>) {
        // An fd's kernel path is compared across the entire process tree. A stronger use of
        // another lifetime at the same path can conservatively disqualify both opens.
        match descriptor {
            Some(Kernel::Path(path)) if path.is_absolute() && plain(&path) => {
                self.ordinary.insert(path);
            }
            Some(Kernel::Object(_)) => {}
            _ => self.unnamed = true,
        }
    }

    pub(super) fn anchors(
        mut self,
        questions: &[Question],
        private: Option<&Path>,
    ) -> Option<Box<Orders>> {
        if self.unnamed || moved_directory(questions, private) {
            return None;
        }
        self.ordinary
            .extend(questions.iter().filter_map(direct_descriptor));
        let anchors: Vec<_> = questions
            .iter()
            .filter(|question| {
                opened_directory(question).is_some_and(|path| !self.ordinary.contains(path))
            })
            .map(|question| question.order)
            .collect();
        (!anchors.is_empty()).then(|| Box::new(Orders(anchors)))
    }
}

fn opened_directory(question: &Question) -> Option<&Path> {
    if question.act != Act::Open
        || question.outcome != Outcome::Ok
        || !question.flag("O_DIRECTORY")
        || !question.flag("O_RDONLY")
        || question.flags.split('|').any(|flag| {
            !matches!(
                flag,
                "O_RDONLY" | "O_DIRECTORY" | "O_CLOEXEC" | "O_LARGEFILE"
            )
        })
    {
        return None;
    }
    question
        .kernel
        .as_ref()?
        .path()
        .filter(|path| path.is_absolute() && plain(path))
}

fn direct_descriptor(question: &Question) -> Option<PathBuf> {
    match &question.base {
        Base::Descriptor(path) if question.path.as_os_str().is_empty() => Some(path.clone()),
        _ => None,
    }
}

fn moved_directory(questions: &[Question], private: Option<&Path>) -> bool {
    questions.iter().any(|q| {
        q.outcome.is_ok()
            && (matches!(q.call, "rename" | "renameat" | "renameat2" | "rmdir")
                || q.call == "unlinkat" && q.flag("AT_REMOVEDIR"))
            && !in_private(&target(q), private)
    })
}

fn in_private(path: &Path, private: Option<&Path>) -> bool {
    plain(path) && private.is_some_and(|root| path != root && path.starts_with(root))
}
