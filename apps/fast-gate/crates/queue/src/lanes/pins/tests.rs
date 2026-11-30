use super::*;
use crate::lanes::MountIntent;
use fast_gate_home::ProjectId;

fn pins(project: &str, epoch: &str) -> LanePins {
    LanePins::empty(
        LaneId {
            project: ProjectId::explicit(project).unwrap(),
            slot: 0,
        },
        RunId::new(epoch).unwrap(),
    )
}

fn grant(run: &str, seq: u64) -> Registration {
    Registration {
        run: RunId::new(run).unwrap(),
        seq,
        ledger_root: None,
    }
}

#[test]
fn source_intent_accepts_only_one_exact_provider() {
    let mut slot = pins("project", "epoch");
    let writer = grant("producer", 1);
    let generation = slot.begin_write(writer.clone()).unwrap();
    let expected = SourceIntent {
        manifest: [1; 32],
        policy: [2; 32],
        logical_root: "/workspace".into(),
    };
    let provider = RootIdentity {
        device: 1,
        inode: 2,
        mount: 3,
        birth: None,
    };
    let other = RootIdentity {
        mount: 4,
        ..provider
    };
    slot.expect_source(&generation, &writer, expected.clone())
        .unwrap();
    assert_eq!(slot.publish(&generation, &writer, []), Err(PinError::Stale));
    let parent = tempfile::tempdir().unwrap();
    let plan = MountIntent::plan(parent.path()).unwrap();
    let other_plan = MountIntent::plan(parent.path()).unwrap();
    slot.start_publication(&generation, &writer, &plan).unwrap();
    assert_eq!(
        slot.abort_publication(&generation, &other_plan),
        Err(PinError::Stale)
    );
    for mismatched in [
        SourceIntent {
            manifest: [8; 32],
            ..expected.clone()
        },
        SourceIntent {
            policy: [8; 32],
            ..expected.clone()
        },
        SourceIntent {
            logical_root: "/other".into(),
            ..expected.clone()
        },
    ] {
        assert_eq!(
            slot.bind_publication(&generation, &writer, &mismatched, &plan, other),
            Err(PinError::Stale)
        );
    }
    slot.bind_publication(&generation, &writer, &expected, &plan, provider)
        .unwrap();
    assert_eq!(
        slot.bind_publication(&generation, &writer, &expected, &plan, other),
        Err(PinError::Stale)
    );
    assert!(slot.matches_publication(&generation, &expected, provider));
    assert!(!slot.matches_publication(&generation, &expected, other));
}

#[test]
fn transfer_protects_waiting_and_running_readers_before_reuse() {
    let mut slot = pins("project", "first");
    let producer = grant("producer", 1);
    let next_writer = grant("next", 2);
    let reader = grant("reader", 3);
    let unstarted = grant("unstarted", 4);
    let generation = slot.begin_write(producer.clone()).unwrap();
    assert_eq!(slot.begin_write(next_writer.clone()), Err(PinError::Busy));
    slot.publish(
        &generation,
        &producer,
        [reader.run.clone(), unstarted.run.clone()],
    )
    .unwrap();
    assert_eq!(slot.begin_retirement(&generation), Err(PinError::Busy));

    slot.start_reader(&generation, reader.clone()).unwrap();
    assert_eq!(
        slot.start_reader(&generation, reader.clone()),
        Err(PinError::Busy)
    );
    assert_eq!(
        slot.reader_did_not_start(&generation, &reader.run),
        Err(PinError::Stale)
    );
    assert_eq!(
        slot.reader_retired(&generation, &grant("reader", 999)),
        Err(PinError::Stale)
    );
    slot.reader_did_not_start(&generation, &unstarted.run)
        .unwrap();
    assert_eq!(slot.begin_write(next_writer.clone()), Err(PinError::Busy));
    slot.reader_retired(&generation, &reader).unwrap();
    let next = slot.begin_write(next_writer).unwrap();
    assert_ne!(next, generation);
    assert_eq!(
        slot.reader_retired(&generation, &reader),
        Err(PinError::Stale)
    );
}

#[test]
fn failed_writer_requires_explicit_removal_and_old_epochs_are_fenced() {
    let writer = grant("writer", 1);
    let mut slot = pins("project", "first");
    let old = slot.begin_write(writer.clone()).unwrap();
    let mut recovered = pins("project", "second");
    let current = recovered.begin_write(writer.clone()).unwrap();
    assert_eq!(recovered.publish(&old, &writer, []), Err(PinError::Stale));
    assert_eq!(
        recovered.discard_writer(&current, &grant("writer", 2)),
        Err(PinError::Stale)
    );
    recovered.discard_writer(&current, &writer).unwrap();
    assert_eq!(recovered.begin_write(writer.clone()), Err(PinError::Busy));
    recovered.begin_retirement(&current).unwrap();
    assert_eq!(recovered.begin_write(writer.clone()), Err(PinError::Busy));
    assert_eq!(recovered.finish_retirement(&old), Err(PinError::Stale));
    recovered.finish_retirement(&current).unwrap();
    assert_ne!(recovered.begin_write(writer).unwrap(), current);
}

#[test]
fn invalid_publish_leaves_the_original_writer_in_charge() {
    let mut slot = pins("project", "first");
    let writer = grant("writer", 1);
    let reader = RunId::new("reader").unwrap();
    let generation = slot.begin_write(writer.clone()).unwrap();
    assert_eq!(
        slot.publish(&generation, &writer, [reader.clone(), reader]),
        Err(PinError::DuplicateConsumer)
    );
    assert_eq!(slot.begin_retirement(&generation), Err(PinError::Busy));
    slot.publish(&generation, &writer, []).unwrap();
    slot.begin_retirement(&generation).unwrap();
    slot.finish_retirement(&generation).unwrap();
}
