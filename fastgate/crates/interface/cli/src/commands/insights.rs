//! Present bounded, advisory project analytics in the existing output modes, and copy a launcher's
//! measured memory into the samples the analytics keep.

use fastgate_analytics::insights::{
    Configured, Insight, MemorySample, Receipt, Snapshot, TargetSettings, TempPeaks, TimeLimit,
    UnitKind,
};
use fastgate_store::Home;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::SelectionKind;
use std::fmt::Write;
use std::path::Path;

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

/// What the project's config says of its test targets now.
pub(crate) fn configured(home: &Home, loaded: &Loaded) -> Configured {
    let targets = loaded.config.runs.keys().filter_map(|name| {
        let of = loaded.config.model.targets.get(name)?;
        let report = loaded.target_settings_report(name)?;
        let written = |key: &str, ms: u64| {
            let place = report.sources.get(key)?;
            let file = Path::new(place.file.as_ref()?);
            let file = file.strip_prefix(&loaded.root).unwrap_or(file);
            let place = format!("`{}` line {}", file.display(), place.line?);
            Some(TimeLimit { ms, place })
        };
        let set = &report.settings.run;
        let settings = TargetSettings {
            timeout: written("timeout", set.timeout_ms),
            budget: set.budget_ms.and_then(|ms| written("budget", ms)),
            opt_in: of.selection == SelectionKind::OptIn,
        };
        Some((name.clone(), settings))
    });
    Configured {
        targets: targets.collect(),
        databases: super::db::known_databases(home, loaded),
    }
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
