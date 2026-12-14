//! What a ref that names no commit, or a ref that shares no commit with HEAD, means in a clone whose
//! history was cut at a depth.
//!
//! A shallow clone holds only the newest commits of what it fetched. A ref it never fetched names
//! nothing, and two histories whose common commits lie below the cut share nothing here, though
//! they may share history in the repository the clone came from. So in a shallow clone a missing
//! merge base means "fetch more", never "these histories are unrelated". Git is asked whether the
//! clone is shallow only on these failure paths, so a run that finds its merge base pays nothing.

use crate::git::Repo;
use crate::git::run::{fail, value};
use fastgate_diag::{Diagnostic, codes};

impl Repo {
    /// Whether this clone's history was cut at a depth, so some commits behind it were never
    /// fetched.
    pub fn is_shallow(&self) -> fastgate_diag::Result<bool> {
        let ran = self.git(&["rev-parse", "--is-shallow-repository"], &[])?;
        match value(ran.stdout, "git's shallow answer")?.as_str() {
            "true" => Ok(true),
            "false" => Ok(false),
            other => Err(fail(
                &codes::git::GIT_FAILED,
                format!("`git rev-parse --is-shallow-repository` answered `{other}`"),
            )),
        }
    }

    /// The error for a ref that names no commit here. In a shallow clone it says the ref may not
    /// have been fetched.
    pub(in crate::git) fn unknown_ref(&self, reference: &str) -> Box<Diagnostic> {
        if reference == "HEAD" {
            let why = "the repository has no commit to compare with. Commit first, or run \
                       `fastgate gate --all`, which needs none";
            let error = Diagnostic::error(&codes::git::UNKNOWN_REF, why);
            return error.next("fastgate gate --all").boxed();
        }
        let error = fail(
            &codes::git::UNKNOWN_REF,
            format!("`{reference}` names no commit here"),
        );
        match self.is_shallow() {
            Ok(false) => error,
            Ok(true) => Box::new(error.note(
                "this clone is shallow, so the ref may not have been fetched; fetch it, with history \
                 back to where it meets HEAD, then retry",
            )),
            Err(why) => why,
        }
    }

    /// The error for a ref and HEAD that share no commit here: unrelated histories in a full clone,
    /// and history not fetched in a shallow one, which more history can mend.
    pub(in crate::git) fn no_merge_base(&self, reference: &str) -> Box<Diagnostic> {
        match self.is_shallow() {
            Ok(false) => fail(
                &codes::git::NO_MERGE_BASE,
                format!("`{reference}` and HEAD share no commit"),
            ),
            Ok(true) => Diagnostic::error(
                    &codes::git::SHALLOW_HISTORY,
                    format!(
                        "this clone is shallow, and the commits it holds for `{reference}` and HEAD \
                         share none"
                    ),
                )
                .note("to fetch less than the whole history, deepen it step by step with `git fetch --deepen=<n>`").boxed(),
            Err(why) => why,
        }
    }
}
