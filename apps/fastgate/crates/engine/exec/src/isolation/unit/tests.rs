use super::*;
use crate::isolation::spec::UnitSpec;
use std::time::Duration;

fn no_evidence(_: &Path, _: Option<Instant>) -> Result<UnitCheck, String> {
    Ok(Box::new(|| Ok(())))
}

fn spec() -> UnitSpec {
    UnitSpec::run("fixture-run", Instant::now() + Duration::from_secs(5))
}

#[test]
fn an_enclosing_slice_names_its_folder_and_lends_its_evidence() {
    let dir = PathBuf::from("/sys/fs/cgroup/user.slice/fastgate-q1.slice/w.slice");
    let unit = Unit::enclosing_slice(dir.clone(), no_evidence);
    assert_eq!(
        unit.handle(),
        &Handle::Slice {
            unit: "w.slice".into(),
            dir: dir.clone()
        }
    );
    assert_eq!(unit.dir(), Some(dir.as_path()));
    assert_eq!(unit.kind(), Kind::Systemd);
    assert!(unit.parallel(), "targets in a slice retire apart");
    assert!(unit.evidence().is_some());
    assert_eq!(unit.applied(), &Applied::not_asked());
    assert!(
        unit.target(0).is_none(),
        "only a slice this process made has targets"
    );
    assert_eq!(unit.close(), Ok(()), "its owner ends it");
}

#[test]
fn a_spec_beyond_a_run_unit_is_refused_before_anything_is_submitted() {
    let changes: [fn(&mut UnitSpec); 5] = [
        |s: &mut UnitSpec| s.memory = Some(1 << 30),
        |s: &mut UnitSpec| s.memory_soft = Some(1 << 30),
        |s: &mut UnitSpec| s.cpu = Some(crate::isolation::types::CpuClass::Suite),
        |s: &mut UnitSpec| s.io_accounting = true,
        |s: &mut UnitSpec| s.name.level = Level::Target(0),
    ];
    let mut asks = Vec::new();
    for change in changes {
        let mut asked = spec();
        change(&mut asked);
        asks.push(asked);
    }
    for asked in asks {
        let recorded = std::cell::Cell::new(false);
        let made = create_slice(None, &asked, &|_| {
            recorded.set(true);
            Ok(())
        });
        assert!(
            matches!(made, Err(CreateFault::Unsubmitted(_))),
            "{asked:?}"
        );
        assert!(!recorded.get(), "nothing is recorded for a refused unit");
    }
}

#[test]
fn a_process_group_holds_no_limit_and_nests_in_nothing() {
    assert!(matches!(
        create_group(None, &spec()),
        Err(CreateFault::Unsubmitted(why)) if why.contains("swap")
    ));
    let mut no_swap = spec();
    no_swap.swap_off = false;
    let parent = Unit::enclosing_slice(PathBuf::from("/sys/fs/cgroup/p.slice"), no_evidence);
    assert!(matches!(
        create_group(Some(&parent), &no_swap),
        Err(CreateFault::Unsubmitted(_))
    ));
}

#[test]
fn only_an_uncertain_or_unstopped_unit_keeps_its_record() {
    for (fault, keeps) in [
        (CreateFault::Unsubmitted("a".into()), false),
        (CreateFault::Retired("a".into()), false),
        (CreateFault::Uncertain("a".into()), true),
        (
            CreateFault::Evidence {
                why: "a".into(),
                stopped: true,
            },
            false,
        ),
        (
            CreateFault::Evidence {
                why: "a".into(),
                stopped: false,
            },
            true,
        ),
    ] {
        assert_eq!(fault.leaves_unit(), keeps, "{fault:?}");
        assert_eq!(fault.why(), "a");
    }
}
