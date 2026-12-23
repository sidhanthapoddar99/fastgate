//! How the doctor reports a run's write accounting, and the opt-in fix the host's backend offers.

use fastgate_exec::capabilities::writes::{self, Accounting, DropIn};
use serde::Serialize;
use std::io;

#[derive(Debug, Serialize)]
pub(super) struct Report {
    pub source: &'static str,
    pub reason: Option<String>,
    pub proposal: Option<DropIn>,
    pub applied: bool,
    /// Why no fix can be asked for here at all.
    #[serde(skip)]
    unfixable: Option<&'static str>,
}

/// The source of a host that counts writes for each process and not for a run.
const PER_PROCESS: &str = "getrusage";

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
            Accounting::Fallback { reason, fix } => report(PER_PROCESS, Some(reason), fix, None),
            Accounting::Unavailable(why) => {
                report("unavailable", Some(why.into()), None, Some(why))
            }
        }
    }

    /// Whether a run's writes are counted here only while one target runs alone.
    pub(super) fn is_partial(&self) -> bool {
        self.source == PER_PROCESS
    }

    pub(super) fn fix(
        &mut self,
        confirm: impl FnOnce(&str) -> io::Result<bool>,
        install: impl FnOnce(&DropIn) -> io::Result<()>,
    ) -> io::Result<()> {
        if let Some(why) = self.unfixable {
            return Err(io::Error::new(io::ErrorKind::Unsupported, why));
        }
        if let Some(proposal) = &self.proposal
            && confirm(&format!("{}\n{}", writes::WITHOUT, preview(proposal)))?
        {
            install(proposal)?;
            self.applied = true;
        }
        Ok(())
    }
}

/// What the fix would do, shown before its question and in the report.
pub(super) fn preview(fix: &DropIn) -> String {
    format!(
        "Create {} with these contents:\n{}\nRun {}. {}",
        fix.path, fix.content, fix.reload, fix.takes_effect
    )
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
            takes_effect: "It works after your next login.",
        }
    }

    #[test]
    fn the_proposal_is_installed_only_after_a_yes() {
        let mut report = Report::of(Accounting::Fallback {
            reason: "the live user manager does not expose io".into(),
            fix: Some(drop_in()),
        });
        assert_eq!(report.source, "getrusage");
        assert!(report.is_partial());
        let writes = Cell::new(0);
        let install = |_: &DropIn| {
            writes.set(writes.get() + 1);
            Ok(())
        };
        let asked = Cell::new(false);
        let decline = |shown: &str| {
            asked.set(shown.contains("not recorded") && shown.contains("Delegate=cpu io"));
            Ok(false)
        };
        report.fix(decline, install).expect("decline");
        assert!(asked.get(), "the question says why, and what changes");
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
