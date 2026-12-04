use super::*;
use crate::{Control, Ctx, Mode, Status, Tool, Unit, run_all};
use fastgate_observe::{Act, Base, Follow, Outcome, Question};
use std::fs;

mod cargo;

fn target(role: Role) -> Target<'static> {
    Target {
        unit: "unit",
        root: Path::new("/p"),
        role,
    }
}

fn log() -> QuestionLog {
    QuestionLog::from_parts("/p".into(), "/p".into(), Vec::new(), Vec::new(), 0)
}

fn child_cost() -> Cost {
    Cost {
        children: 1,
        ..Cost::default()
    }
}

#[test]
fn a_missing_tracer_records_nothing_and_says_why() {
    let missing = Recording::probed(Ok(false));
    assert!(
        missing
            .unavailable()
            .is_some_and(|why| why.contains("strace 7.0"))
    );
    let failed = Recording::probed(Err(io::ErrorKind::TimedOut.into()));
    assert!(
        failed
            .unavailable()
            .is_some_and(|why| why.contains("failed"))
    );
    assert_eq!(Recording::probed(Ok(true)).unavailable(), None);
}

#[test]
fn one_unrecorded_child_leaves_its_part_unrecorded_and_the_other_part_whole() {
    let recording = Recording::probed(Ok(true));
    let run = recording.begin("unit");
    let one = Cost {
        children: 1,
        elapsed: Duration::from_millis(3),
        finish: Duration::from_millis(1),
    };
    recording.add(target(Role::Probe), Child::Recorded(Box::new(log())), one);
    recording.add(target(Role::Check), Child::Refused("ioctl".into()), one);
    recording.add(
        target(Role::Check),
        Child::NotRecorded("missing".into()),
        one,
    );
    recording.add(target(Role::Check), Child::Recorded(Box::new(log())), one);
    recording.version("unit", "7.0.2");
    drop(run);
    let record = recording.take("unit").expect("a record");
    assert!(record.probe.log.recorded().is_some());
    assert_eq!(record.check.log.note(), "not recorded: missing");
    assert_eq!(record.check.cost.children, 3);
    assert!(record.check.cost.elapsed >= Duration::from_millis(9));
    assert!(record.check.cost.finish >= Duration::from_millis(3));
    assert_eq!(record.version.as_deref(), Some("7.0.2"));
    assert!(recording.take("unit").is_none(), "a record is taken once");
}

#[test]
fn a_refused_child_refuses_its_part_and_a_part_with_no_child_is_not_recorded() {
    let recording = Recording::probed(Ok(true));
    let run = recording.begin("unit");
    recording.add(
        target(Role::Check),
        Child::Recorded(Box::new(log())),
        child_cost(),
    );
    recording.add(
        target(Role::Check),
        Child::Refused("network".into()),
        child_cost(),
    );
    drop(run);
    let record = recording.take("unit").expect("a record");
    assert_eq!(record.check.log.note(), "refused: network");
    assert!(matches!(record.probe.log, Log::NotRecorded(_)));
}

fn duplicate_fixture(root: &Path, folder: &str, version: &str) -> Unit {
    let bin = root.join(folder);
    fs::create_dir(&bin).expect("tool directory");
    fs::write(
        bin.join("ruff"),
        include_str!("../../../tests/fakes/ruff.sh"),
    )
    .expect("tool");
    fs::write(bin.join("version.txt"), format!("ruff {version}\n")).expect("version");
    fs::write(bin.join("file.py"), "x = 1\n").expect("input");
    Unit {
        name: "duplicate".into(),
        tool: Tool::Ruff,
        root: folder.into(),
        paths: vec!["file.py".into()],
        launcher: vec!["/bin/sh".into()],
        executable: Some("./ruff".into()),
        version: version.into(),
        project_file: None,
        args: Vec::new(),
    }
}

#[test]
fn distinct_jobs_with_one_name_keep_their_verdicts_but_have_no_joint_evidence() {
    let project = tempfile::tempdir().expect("project");
    let units = [
        duplicate_fixture(project.path(), "first", "0.17.6"),
        duplicate_fixture(project.path(), "second", "0.17.7"),
    ];
    let files = ["first/file.py".into(), "second/file.py".into()];
    let recording = Recording::probed(Ok(false));
    let ctx = Ctx {
        root: project.path(),
        project_files: &files,
        tracked_files: &files,
        mode: Mode::Check,
        threads: 1,
        limit: Duration::from_secs(30),
        control: Control {
            recording: Some(&recording),
            inherit_affinity: true,
            ..Control::default()
        },
    };
    for (result, unit) in run_all(&units, ctx, 2).into_iter().zip(&units) {
        assert_eq!(result.status(), Status::Passed, "{:?}", result.problems());
        assert_eq!(result.version.as_ref(), Some(&unit.version));
    }
    let record = recording.take("duplicate").expect("duplicate record");
    assert_eq!(record.version, None, "no probe owns this version");
    assert!(matches!(record.probe.log, Log::Refused(_)));
    assert!(matches!(record.check.log, Log::Refused(_)));
}

#[test]
fn overlapping_writers_keep_the_record_private_until_all_have_finished() {
    let recording = Recording::probed(Ok(true));
    let first = recording.begin("unit");
    recording.add(
        target(Role::Probe),
        Child::Recorded(Box::new(log())),
        child_cost(),
    );
    recording.version("unit", "7.0.2");
    assert!(recording.take("unit").is_none());

    let second = recording.begin("unit");
    recording.add(
        target(Role::Check),
        Child::Recorded(Box::new(log())),
        child_cost(),
    );
    recording.version("unit", "7.0.3");
    drop(first);
    assert!(recording.take("unit").is_none());
    drop(second);

    let record = recording.take("unit").expect("all writers done");
    assert!(record.version.is_none());
    for part in [record.probe, record.check] {
        assert_eq!(part.cost.children, 1);
        assert!(part.log.note().contains("same unit name"));
    }
}

#[test]
fn a_new_job_cannot_claim_a_finished_record_with_the_same_name() {
    let recording = Recording::probed(Ok(true));
    let first = recording.begin("unit");
    recording.add(
        target(Role::Check),
        Child::Recorded(Box::new(log())),
        child_cost(),
    );
    drop(first);

    let second = recording.begin("unit");
    assert!(recording.take("unit").is_none());
    drop(second);
    let record = recording.take("unit").expect("the duplicate job was noted");
    assert!(record.check.log.note().contains("same unit name"));
    let clean = recording.begin("unit");
    recording.add(
        target(Role::Check),
        Child::Recorded(Box::new(log())),
        child_cost(),
    );
    drop(clean);
    assert!(
        recording
            .take("unit")
            .unwrap()
            .check
            .log
            .recorded()
            .is_some()
    );
}

fn large_log() -> QuestionLog {
    large_log_from(7)
}

fn large_log_from(pid: u32) -> QuestionLog {
    let question = Question {
        order: 0,
        pid,
        call: "openat",
        act: Act::Open,
        base: Base::Root,
        path: "file.py".into(),
        follow: Follow::Follow,
        flags: "O_RDONLY".into(),
        outcome: Outcome::Ok,
        kernel: None,
    };
    let questions = vec![question; 40 * 1024 * 1024 / (4 * size_of::<Question>())];
    QuestionLog::from_parts("/p".into(), "/p".into(), questions, Vec::new(), 0)
}

#[test]
fn a_large_native_unit_keeps_every_child_within_its_funded_allowance() {
    let recording = Recording::with_workload(Ok(true), 1500, 1 << 30);
    let child = target(Role::Check);
    let writer = recording.begin(child.unit);
    let first = large_log_from(1);
    let second = large_log_from(2);
    let expected = first.questions().len() + second.questions().len();
    recording.add(child, Child::Recorded(Box::new(first)), child_cost());
    recording.add(child, Child::Recorded(Box::new(second)), child_cost());
    drop(writer);
    let record = recording.take(child.unit).unwrap();
    let log = record.check.log.recorded().expect("the complete large log");
    assert_eq!(log.questions().len(), expected);
    assert_eq!(log.questions().last().map(|question| question.pid), Some(2));
}

#[test]
fn two_units_share_one_allowance_for_retained_logs() {
    let recording = Recording::probed(Ok(true));
    let one = target(Role::Check);
    let other = Target {
        unit: "other",
        ..one
    };
    let one_run = recording.begin(one.unit);
    let other_run = recording.begin(other.unit);
    recording.add(one, Child::Recorded(Box::new(large_log())), child_cost());
    recording.add(other, Child::Recorded(Box::new(large_log())), child_cost());
    drop(one_run);
    drop(other_run);
    let accepted = recording.take(one.unit).expect("first record");
    let refused = recording.take(other.unit).expect("second record");
    assert!(accepted.check.log.recorded().is_some());
    assert!(refused.check.log.note().contains("aggregate"));
}

#[test]
fn an_overflowing_part_releases_its_logs_and_discards_later_ones() {
    let recording = Recording::probed(Ok(true));
    let one = target(Role::Check);
    let other = Target {
        unit: "other",
        ..one
    };
    let one_run = recording.begin(one.unit);
    let other_run = recording.begin(other.unit);
    for _ in 0..3 {
        recording.add(one, Child::Recorded(Box::new(large_log())), child_cost());
    }
    recording.add(other, Child::Recorded(Box::new(large_log())), child_cost());
    drop(one_run);
    drop(other_run);

    let refused = recording.take(one.unit).expect("overflowed record");
    let accepted = recording.take(other.unit).expect("other record");
    assert!(refused.check.log.note().contains("aggregate"));
    assert_eq!(refused.check.cost.children, 3);
    assert!(accepted.check.log.recorded().is_some());
}
