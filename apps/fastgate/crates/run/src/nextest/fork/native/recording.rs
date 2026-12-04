//! Isolate optional recorder memory from the case verdict.

use super::{producer, wire};
use crate::folder::Folder;
use fastgate_process::process::capture::{
    CaseGroups, RecorderGroup, RecorderUsage, has_closed_case_descriptors,
};
use fastgate_queue::history::{RecorderPeak, recorder_room};

pub(super) fn case_groups(request: &wire::Request) -> Result<CaseGroups, wire::Reply> {
    let Some(recording) = &request.case_recording else {
        return CaseGroups::open().map_err(|why| wire::Reply::Incomplete {
            reason: format!("the target scope cannot host separate case cgroups: {why}"),
        });
    };
    if !has_closed_case_descriptors() {
        return Err(wire::Reply::RecordingUnavailable {
            reason: "Rust case recording requires a closed inherited descriptor table".into(),
        });
    }
    CaseGroups::recording(
        recorder_limit(recording.memory_cap)
            .map_err(|reason| wire::Reply::RecordingUnavailable { reason })?,
    )
    .map_err(|why| wire::Reply::RecordingUnavailable {
        reason: format!("the target scope could not isolate recorder memory: {why}"),
    })
}

fn recorder_limit(requested: Option<u64>) -> Result<u64, String> {
    use fastgate_queue::machine::cgroup;
    let mut room = None::<u64>;
    for path in cgroup::bounds().map_err(|why| why.cause)? {
        if let Some(limit) = cgroup::memory(&path).map_err(|why| why.cause)? {
            room = Some(room.map_or(limit.room(), |old| old.min(limit.room())));
        }
    }
    const MIB: u64 = 1 << 20;
    room.map(recorder_room)
        .map(|room| room.min(requested.unwrap_or(room)) / MIB * MIB)
        .filter(|limit| *limit > 0)
        .ok_or_else(|| "the enclosing grant leaves no verifiable recorder memory allowance".into())
}

pub(super) fn measure(folder: &Folder, group: &RecorderGroup, completed: bool) {
    use std::io::Write;
    let Ok(usage) = group.retired_usage() else {
        let _ = writeln!(
            std::io::stderr().lock(),
            "Rust recorder memory telemetry unavailable"
        );
        return;
    };
    let pressure = group.pressure_fault().is_some();
    let resident = usage
        .sampled_resident_proxy
        .map_or_else(|| "unknown".into(), |bytes| bytes.to_string());
    let _ = writeln!(
        std::io::stderr().lock(),
        "Rust recorder memory peak_bytes={} cap_bytes={} max_events={} oom_kill={} \
         sampled_resident_proxy_bytes={resident} pressure_fault={pressure} recording_completed={completed}",
        usage.peak,
        usage.limit,
        usage.events.max,
        usage.events.oom_kill,
    );
    if let Some(peak) = eligible(usage, completed, pressure)
        && wire::write(folder, wire::RECORDER_PEAK, &peak).is_ok()
    {
        eprintln!(
            "Rust recorder peak {} bytes at a hard cap of {} bytes{}",
            peak.bytes,
            peak.limit,
            if peak.capped { " (cap reached)" } else { "" },
        );
    }
}

fn eligible(usage: RecorderUsage, completed: bool, pressure: bool) -> Option<RecorderPeak> {
    let capped = usage.events.max > 0 || usage.events.oom_kill > 0;
    (usage.peak > 0
        && usage.limit > 0
        && (capped || (completed && !pressure && usage.peak <= usage.limit)))
        .then_some(RecorderPeak {
            bytes: usage.peak,
            limit: usage.limit,
            capped,
        })
}

pub(super) fn finish_recording(mut reply: wire::Reply, group: &RecorderGroup) -> wire::Reply {
    match group.verdict_oom() {
        Ok(false) => {}
        Ok(true) => {
            return wire::Reply::Incomplete {
                reason: "the Rust verdict cgroup recorded an OOM event".into(),
            };
        }
        Err(why) => {
            return wire::Reply::Incomplete {
                reason: format!("the Rust verdict memory events could not be verified: {why}"),
            };
        }
    }
    let Some(why) = producer::memory_refusal(group) else {
        return reply;
    };
    eprintln!("{why}");
    if let wire::Reply::Completed {
        subset_applied,
        case_evidence,
        ..
    } = &mut reply
    {
        *case_evidence = None;
        if let Some(applied) = subset_applied {
            applied.refuse_omissions();
        }
    }
    reply
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_process::process::capture::RecorderMemory;

    #[test]
    fn only_complete_recorder_peaks_or_a_proved_cap_stop_can_size_another_run() {
        let usage = |peak, limit, max| RecorderUsage {
            peak,
            limit,
            events: RecorderMemory { max, oom_kill: 0 },
            sampled_resident_proxy: None,
        };
        assert!(eligible(usage(6, 8, 0), false, false).is_none());
        assert!(eligible(usage(6, 8, 0), true, true).is_none());
        assert!(eligible(usage(0, 8, 0), true, false).is_none());
        assert!(eligible(usage(9, 8, 0), true, false).is_none());
        let clean = eligible(usage(6, 8, 0), true, false).unwrap();
        assert_eq!(clean.bytes, 6);
        assert!(!clean.capped);
        let capped = eligible(usage(7, 8, 1), false, true).unwrap();
        assert_eq!(capped.limit, 8);
        assert!(capped.capped);
    }
}
