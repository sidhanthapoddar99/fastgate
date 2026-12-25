use super::*;
use crate::insights::{note, read};
use fastgate_base::time::now_ms;

fn gate(wall_ms: u64) -> Observation {
    Observation {
        gate: Some(GateSample {
            wall_ms,
            targets: Vec::new(),
        }),
        ..Observation::default()
    }
}

fn walls(home: &Home, project: &ProjectId) -> Vec<u64> {
    let saved = load(home.root(), project).unwrap();
    let gates = saved.map(|saved| saved.observations.gates);
    let gates = gates.unwrap_or_default().into_iter();
    gates.map(|gate| gate.wall_ms).collect()
}

#[test]
fn snapshots_are_project_scoped_and_busy_publishers_do_not_wait() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::fixture(dir.path());
    let a = ProjectId::explicit("a").unwrap();
    let b = ProjectId::explicit("b").unwrap();
    let held = Held::take(&home, &a).unwrap();
    assert!(Held::take(&home, &a).is_none());
    note(&home, &a, gate(1));
    assert!(load(home.root(), &a).unwrap().is_none());
    drop(held);

    let mut held = Held::take(&home, &a).unwrap();
    held.saved.snapshot.read_at_ms = 5;
    assert!(held.write());
    drop(held);
    assert_eq!(read(home.root(), &a).unwrap().unwrap().read_at_ms, 5);
    assert!(read(home.root(), &b).unwrap().is_none());
    let all = || load_all(home.root()).unwrap().into_iter();
    assert_eq!(all().map(|one| one.project).collect::<Vec<_>>(), ["a"]);

    let file = |project: &ProjectId| project_directory(&home, project).unwrap().join(SNAPSHOT);
    let whole = fs::read(file(&a)).unwrap();
    for torn in [&whole[..0], &whole[..whole.len() / 2], &[0; 40]] {
        fs::write(file(&a), torn).unwrap();
        assert!(read(home.root(), &a).is_err(), "it is damaged");
        assert_eq!(all().count(), 0, "a view works it out again");
        note(&home, &a, gate(1));
        assert_eq!(walls(&home, &a), [1], "a run heals it");
    }

    fs::copy(file(&a), file(&b)).unwrap();
    assert!(read(home.root(), &b).is_err());
    assert!(load_all(home.root()).is_err());
}

#[test]
fn the_ends_of_runs_leave_their_numbers_and_no_look() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::fixture(dir.path());
    let project = ProjectId::explicit("p").unwrap();
    note(&home, &project, Observation::default());
    assert!(load(home.root(), &project).unwrap().is_none());
    for wall_ms in 1..=6 {
        note(&home, &project, gate(wall_ms));
    }
    assert_eq!(walls(&home, &project), [6, 5, 4, 3]);
    assert!(read(home.root(), &project).unwrap().is_none());
}

#[test]
fn a_memory_sample_stands_for_a_week() {
    let receipt = crate::insights::Receipt {
        peak_bytes: Some(900),
        ..Default::default()
    };
    let sample = MemorySample::from_receipt("unit", UnitKind::Test, 1_000, &receipt).unwrap();
    let seen = Observation {
        memory: vec![sample],
        ..Observation::default()
    };
    let mut kept = Observations::default();
    let now = now_ms();
    kept.insert(seen, now);
    assert_eq!(kept.fresh_memory(now + MEMORY_KEEP_MS).count(), 1);
    assert_eq!(kept.fresh_memory(now + MEMORY_KEEP_MS + 1).count(), 0);
}
