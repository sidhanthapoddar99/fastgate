//! Replay the small set of defined host questions outside ordinary stamp-based lookups.

use super::{Walker, errno_name, kernel_name};
use crate::Refusal;
use fastgate_answer::{LastLink, Refused, host_pseudo};
use fastgate_observe::{AccessRequest, Act, Kernel, Question};
use fastgate_tree::{Ask, Kind};
use std::path::Path;

impl Walker<'_, '_> {
    pub(super) fn host(&mut self, question: &Question, path: &Path) -> Result<(), Refusal> {
        let unanswered = || Refusal::Unanswered {
            order: question.order,
            call: question.call,
            path: path.to_owned(),
        };
        let ask = ask(question).ok_or_else(unanswered)?;
        let found = host_pseudo(path, ask).map_err(|why| no_answer(path, why))?;
        let errno = found.errno().and_then(errno_name);
        if errno != question.outcome.errno() || (found.errno().is_some() && errno.is_none()) {
            return Err(Refusal::Mismatch {
                order: question.order,
                call: question.call,
                path: path.to_owned(),
                logged: question.outcome.errno().unwrap_or("success").to_owned(),
                walked: errno.unwrap_or("success").to_owned(),
            });
        }
        if question.act == Act::Open && question.outcome.is_ok() {
            verify_open(question, path, found.kind()).map_err(|kernel| Refusal::KernelName {
                order: question.order,
                call: question.call,
                path: path.to_owned(),
                kernel,
            })?;
        }
        self.host_ancestors(path)?;
        let label = self.collect.observe_host(path, found)?;
        self.collect.ask(&label, ask)?;
        self.collect
            .reason("host pseudo-file is re-read by content");
        Ok(())
    }

    fn host_ancestors(&mut self, path: &Path) -> Result<(), Refusal> {
        let root = self.live.resolve(Path::new("/"), LastLink::Stop)?;
        self.end(&root)?;
        for parent in path
            .ancestors()
            .skip(1)
            .take_while(|parent| *parent != Path::new("/"))
        {
            let ask = Ask::ENTER | Ask::HOST_PSEUDO_PARENT;
            let found = host_pseudo(parent, ask).map_err(|why| no_answer(parent, why))?;
            let label = self.collect.observe_host(parent, found)?;
            self.collect.ask(&label, ask)?;
        }
        Ok(())
    }
}

fn ask(question: &Question) -> Option<Ask> {
    if question.access_request() == Some(AccessRequest::Exists) {
        return Some(Ask::EXISTS);
    }
    match question.act {
        Act::Open if question.flags.split('|').all(read_flag) => Some(if question.flag("O_PATH") {
            Ask::STAT
        } else {
            Ask::READ
        }),
        Act::Stat if !matches!(question.call, "access" | "faccessat" | "faccessat2") => {
            Some(Ask::STAT)
        }
        // Existence reproduces structural lookup errors, not a permission probe whose
        // successful result could depend on access mode, IDs or ACLs.
        Act::Stat | Act::FileSystem
            if matches!(
                question.outcome.errno(),
                Some("ENOENT" | "ENOTDIR" | "ENAMETOOLONG")
            ) =>
        {
            Some(Ask::EXISTS)
        }
        _ => None,
    }
}

fn read_flag(flag: &str) -> bool {
    matches!(
        flag,
        "O_RDONLY"
            | "O_CLOEXEC"
            | "O_NOFOLLOW"
            | "O_PATH"
            | "O_DIRECTORY"
            | "O_NONBLOCK"
            | "O_NOCTTY"
            | "O_LARGEFILE"
    )
}

fn verify_open(question: &Question, path: &Path, kind: Option<Kind>) -> Result<(), String> {
    match &question.kernel {
        Some(Kernel::Path(target))
            if target == path
                && (!question.flag("O_DIRECTORY") || kind == Some(Kind::Directory)) =>
        {
            Ok(())
        }
        Some(kernel) => Err(kernel_name(kernel)),
        None => Err("no kernel name".into()),
    }
}

fn no_answer(path: &Path, why: Refused) -> Refusal {
    Refusal::NoAnswer {
        path: path.to_owned(),
        why,
    }
}
