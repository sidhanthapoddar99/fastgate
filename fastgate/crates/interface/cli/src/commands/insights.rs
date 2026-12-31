//! What a person at a terminal reads of the project's suggestions after a verdict, and a copy of a
//! launcher's measured memory for the samples the analytics keep.

use crate::frame::spec::Ctx;
use fastgate_analytics::insights::{
    self, Configured, MemorySample, Receipt, Snapshot, TempPeaks, UnitKind,
};
use fastgate_store::{Home, ProjectId};
use fastgate_workspace::config::Loaded;
use std::fmt::Write;
use std::io::IsTerminal;

const TEXT_LIMIT: usize = 3;

/// What a look for a person needs from the config. `None` when nobody reads this answer at a
/// terminal, or when its project wants no advice there.
pub(crate) fn asked(ctx: &Ctx<'_>, loaded: &Loaded) -> Option<Configured> {
    let person = match ctx.live {
        Some(live) => live.draws(),
        None => !ctx.json && std::io::stdout().is_terminal(),
    };
    (person && loaded.show_insights()).then(|| fastgate_status::advice::configured(loaded))
}

/// What is new since the last look, for a person who has the verdict.
pub(crate) fn after(home: &Home, project: &ProjectId, configured: Configured) -> String {
    let found = insights::refresh(home, project, configured);
    found.as_ref().map(text).unwrap_or_default()
}

fn text(snapshot: &Snapshot) -> String {
    let mut text = String::new();
    for insight in snapshot.new_or_worse.iter().take(TEXT_LIMIT) {
        let message = crate::runview::verdict::single_line(&insight.message);
        let _ = writeln!(text, "  {}: {message}", insight.code);
    }
    if text.is_empty() {
        return text;
    }
    format!("Performance insights\n{text}")
}

/// One finished unit's memory sample, or `None` when its numbers cannot stand for its need. Only the
/// receipt's numbers are copied, so nothing else it carries, such as a reason that names a path,
/// reaches the insights. A receipt with no measured peak gives a sample with no peak, which the sample itself may refuse.
pub(crate) fn memory_sample(
    target: impl Into<String>,
    kind: UnitKind,
    grant_bytes: u64,
    finished: &fastgate_queue::Finished,
) -> Option<MemorySample> {
    let receipt = Receipt {
        peak_bytes: finished.measured.as_ref().map(|m| m.peak),
        left: finished.left,
        memory_censored: finished.memory_censored(),
        temp: finished.temp.as_ref().map(|t| TempPeaks {
            tmpdir_peak_bytes: t.tmpdir_peak_bytes,
            tmpdir_limit_bytes: t.tmpdir_limit_bytes,
            scratch_peak_bytes: t.scratch_peak_bytes,
            scratch_limit_bytes: t.scratch_limit_bytes,
        }),
        shmem_peak_bytes: finished.temp.as_ref().and_then(|t| t.shmem_peak_bytes),
    };
    MemorySample::from_receipt(target, kind, grant_bytes, &receipt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_queue::{Ended, Finished, history::Measured};

    #[test]
    fn the_private_receipt_transports_only_numeric_memory_evidence() {
        let receipt = Finished {
            ended: Ended::Exited(std::process::ExitStatus::default()),
            wall_ms: 1,
            measured: Some(Measured {
                at_ms: 1,
                peak: 900,
                cpu_usec: None,
                wall_ms: 1,
            }),
            left: 0,
            cap_at_peak: None,
            hard_memory_limit: false,
            memory_max_events: 0,
            kernel_memory_peak: None,
            temp: None,
            handoff_wait: None,
            write_cap: None,
            unmeasured: Some("unreadable /other/worktree/private".into()),
            disk_low: None,
            ledger_warning: None,
        };
        let sample = memory_sample("unit", UnitKind::Test, 1_000, &receipt).unwrap();
        let mut packet = serde_json::to_value(&sample).unwrap();
        assert_eq!(packet["peak_bytes"], 900);
        assert_eq!(packet["grant_bytes"], 1_000);
        assert!(!packet.to_string().contains("private"));
        packet["first_unreadable_path"] = serde_json::json!("/sibling");
        assert!(serde_json::from_value::<MemorySample>(packet).is_err());
    }
}
