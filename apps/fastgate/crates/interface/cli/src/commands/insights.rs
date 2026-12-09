//! Present bounded, advisory project analytics in the existing output modes, and copy a launcher's
//! measured memory into the samples the analytics keep.

use fastgate_analytics::insights::{Insight, Snapshot};
#[cfg(target_os = "linux")]
use fastgate_analytics::insights::{MemorySample, Receipt, TempPeaks, UnitKind};
use std::fmt::Write;

const TEXT_LIMIT: usize = 3;

pub(crate) fn text(snapshot: &Snapshot) -> String {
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

pub(crate) fn suggestions(snapshot: &Snapshot) -> Option<&[Insight]> {
    (!snapshot.suggestions.is_empty()).then_some(&snapshot.suggestions)
}

/// One finished unit's memory sample, or `None` when its numbers cannot stand for its need. Only the
/// receipt's numbers are copied, so nothing else it carries, such as a warning that names a path,
/// reaches the insights. A temporary root measured only in part gives no temporary peaks. Only a
/// Linux run has a slice that measures memory.
#[cfg(target_os = "linux")]
pub(crate) fn memory_sample(
    target: impl Into<String>,
    kind: UnitKind,
    grant_bytes: u64,
    finished: &fastgate_queue::Finished,
) -> Option<MemorySample> {
    let complete = finished
        .temp
        .as_ref()
        .filter(|usage| !usage.has_unmeasured_root());
    let receipt = Receipt {
        peak_bytes: finished.measured.as_ref().map(|m| m.peak),
        left: finished.left,
        memory_censored: finished.memory_censored(),
        temp: complete.map(|t| TempPeaks {
            tmpdir_peak_bytes: t.tmpdir_peak_bytes,
            tmpdir_limit_bytes: t.tmpdir_limit_bytes,
            scratch_peak_bytes: t.scratch_peak_bytes,
            scratch_limit_bytes: t.scratch_limit_bytes,
        }),
        shmem_peak_bytes: finished.temp.as_ref().and_then(|t| t.shmem_peak_bytes),
    };
    MemorySample::from_receipt(target, kind, grant_bytes, &receipt)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use fastgate_queue::{Ended, Finished, history::Measured};
    use std::os::unix::process::ExitStatusExt;

    #[test]
    fn the_private_receipt_transports_only_numeric_memory_evidence() {
        let receipt = Finished {
            ended: Ended::Exited(std::process::ExitStatus::from_raw(0)),
            wall_ms: 1,
            payload_timing: None,
            measured: Some(Measured {
                at_ms: 1,
                peak: 900,
                cpu_usec: None,
                wall_ms: 1,
            }),
            left: 0,
            warnings: vec!["unreadable /other/worktree/private".into()],
            cap_at_peak: None,
            hard_memory_limit: false,
            memory_max_events: 0,
            payload_status: None,
            kernel_memory_peak: None,
            temp: None,
            handoff_wait: None,
            write_cap: None,
            unmeasured: None,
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
