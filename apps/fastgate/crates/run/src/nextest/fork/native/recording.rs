//! Isolate optional recorder memory from the case verdict.

use super::{producer, wire};
use fastgate_process::process::capture::{CaseGroups, RecorderGroup, has_closed_case_descriptors};

pub(super) fn case_groups(request: &wire::Request) -> Result<CaseGroups, wire::Reply> {
    if request.case_recording.is_none() {
        return CaseGroups::open().map_err(|why| wire::Reply::Incomplete {
            reason: format!("the target scope cannot host separate case cgroups: {why}"),
        });
    }
    if !has_closed_case_descriptors() {
        return Err(wire::Reply::RecordingUnavailable {
            reason: "Rust case recording requires a closed inherited descriptor table".into(),
        });
    }
    CaseGroups::recording(
        recorder_limit().map_err(|reason| wire::Reply::RecordingUnavailable { reason })?,
    )
    .map_err(|why| wire::Reply::RecordingUnavailable {
        reason: format!("the target scope could not isolate recorder memory: {why}"),
    })
}

fn recorder_limit() -> Result<u64, String> {
    use fastgate_queue::machine::cgroup;
    let mut room = None::<u64>;
    for path in cgroup::bounds().map_err(|why| why.cause)? {
        if let Some(limit) = cgroup::memory(&path).map_err(|why| why.cause)? {
            room = Some(room.map_or(limit.room(), |old| old.min(limit.room())));
        }
    }
    const MIB: u64 = 1 << 20;
    // Leave part of every enclosing grant available for the scheduler and peer work.
    room.map(|room| (room - room / 4) / MIB * MIB)
        .filter(|limit| *limit > 0)
        .ok_or_else(|| "the enclosing grant leaves no verifiable recorder memory allowance".into())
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
