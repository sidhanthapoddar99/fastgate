//! How the doctor reports a run's write accounting, and the opt-in fix the host's backend offers.

use fastgate_exec::capabilities::writes::{self, Accounting, DropIn};
use serde::Serialize;
use std::io;

#[derive(Debug, Serialize)]
pub(super) struct Report {
    pub source: &'static str,
    pub reason: Option<String>,
    pub proposal: Option<Proposal>,
    pub applied: bool,
    /// Why no fix can be asked for here at all.
    #[serde(skip)]
    unfixable: Option<&'static str>,
}

#[derive(Debug, Serialize)]
pub(super) struct Proposal {
    path: String,
    content: String,
    reload: &'static str,
    takes_effect: &'static str,
}

impl From<DropIn> for Proposal {
    fn from(fix: DropIn) -> Self {
        Self {
            path: fix.path,
            content: fix.content,
            reload: fix.reload,
            takes_effect: fix.takes_effect,
        }
    }
}

impl Report {
    pub(super) fn inspect() -> Self {
        Self::of(writes::accounting())
    }

    fn of(accounting: Accounting) -> Self {
        let report = |source, reason, proposal, unfixable| Self {
            source,
            reason,
            proposal,
            applied: false,
            unfixable,
        };
        match accounting {
            Accounting::Exact => report("io.stat", None, None, None),
            Accounting::Fallback { reason, fix } => {
                report("getrusage", Some(reason), fix.map(Proposal::from), None)
            }
            Accounting::Unavailable(why) => {
                report("unavailable", Some(why.into()), None, Some(why))
            }
        }
    }

    pub(super) fn fix(
        &mut self,
        confirm: impl FnOnce(&str) -> io::Result<bool>,
        install: impl FnOnce(&Proposal) -> io::Result<()>,
    ) -> io::Result<()> {
        if let Some(why) = self.unfixable {
            return Err(io::Error::new(io::ErrorKind::Unsupported, why));
        }
        if let Some(proposal) = &self.proposal
            && confirm(&proposal.preview())?
        {
            install(proposal)?;
            self.applied = true;
        }
        Ok(())
    }
}

impl Proposal {
    pub(super) fn preview(&self) -> String {
        format!(
            "Create {} with these contents:\n{}\nRun {}. {}",
            self.path, self.content, self.reload, self.takes_effect
        )
    }

    pub(super) fn install(&self) -> io::Result<()> {
        writes::install(&DropIn {
            path: self.path.clone(),
            content: self.content.clone(),
            reload: self.reload,
            takes_effect: self.takes_effect,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn drop_in() -> DropIn {
        DropIn {
            path: "/etc/systemd/system/user@1000.service.d/60-fastgate-io-accounting.conf".into(),
            content: "[Service]\nDelegate=cpu io memory pids\n".into(),
            reload: "sudo systemctl daemon-reload",
            takes_effect: "After the next clean start of the user manager.",
        }
    }

    #[test]
    fn the_proposal_is_installed_only_after_a_yes() {
        let mut report = Report::of(Accounting::Fallback {
            reason: "the live user manager does not expose io".into(),
            fix: Some(drop_in()),
        });
        assert_eq!(report.source, "getrusage");
        let writes = Cell::new(0);
        let install = |_: &Proposal| {
            writes.set(writes.get() + 1);
            Ok(())
        };
        report.fix(|_| Ok(false), install).expect("decline");
        assert_eq!(writes.get(), 0);
        assert!(!report.applied);
        report.fix(|_| Ok(true), install).expect("accept");
        assert_eq!(writes.get(), 1);
        assert!(report.applied);
    }

    #[test]
    fn each_accounting_reads_as_its_source_and_only_an_unavailable_one_refuses_a_fix() {
        let exact = Report::of(Accounting::Exact);
        assert_eq!((exact.source, exact.reason.as_deref()), ("io.stat", None));
        let mut none = Report::of(Accounting::Unavailable("no manager here"));
        assert_eq!(none.source, "unavailable");
        assert_eq!(none.reason.as_deref(), Some("no manager here"));
        let refused = none
            .fix(|_| Ok(true), |_| Ok(()))
            .expect_err("no fix can be asked for");
        assert_eq!(refused.kind(), io::ErrorKind::Unsupported);
        assert_eq!(refused.to_string(), "no manager here");
        let json = serde_json::to_value(&none).expect("json");
        assert!(json.get("unfixable").is_none(), "{json}");
    }
}
