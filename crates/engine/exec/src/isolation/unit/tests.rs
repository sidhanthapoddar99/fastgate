use super::*;
use crate::isolation::spec::{Level, UnitSpec};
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
    let unit = Unit::enclosing_slice(dir.clone(), Applied::not_asked(), no_evidence);
    assert_eq!(
        unit.handle(),
        &Handle::Slice {
            unit: "w.slice".into(),
            dir: dir.clone(),
            ownership: Default::default(),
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
fn a_process_group_holds_no_limit_and_nests_only_in_a_group() {
    assert!(matches!(
        create_group(None, &spec(), &|_| Ok(())),
        Err(CreateFault::Unsubmitted(why)) if why.contains("swap")
    ));
    let mut no_swap = spec();
    no_swap.swap_off = false;
    let parent = Unit::enclosing_slice(
        PathBuf::from("/sys/fs/cgroup/p.slice"),
        Applied::not_asked(),
        no_evidence,
    );
    assert!(matches!(
        create_group(Some(&parent), &no_swap, &|_| Ok(())),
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

#[test]
fn a_slice_asked_to_leave_swap_on_is_refused_before_anything_is_submitted() {
    let recorded = std::cell::Cell::new(false);
    let made = create_slice(None, &spec().swap_inherited(), &|_| {
        recorded.set(true);
        Ok(())
    });
    assert!(
        matches!(&made, Err(CreateFault::Unsubmitted(why)) if why.contains("swap")),
        "{:?}",
        made.err()
    );
    assert!(!recorded.get(), "nothing is recorded for a refused unit");
}

/// Set in the child that makes the group, because making it changes what this process owns.
const GROUP_CHILD: &str = "FG_TEST_GROUP_UNIT";

#[test]
fn the_group_backend_names_the_group_this_process_runs_in_for_a_run_with_swap_inherited() {
    if std::env::var_os(GROUP_CHILD).is_some() {
        let recorded = std::cell::RefCell::new(None);
        let made = crate::isolation::Backend::Group(crate::isolation::group::Driver).create(
            None,
            &spec().swap_inherited(),
            &|claim| match claim {
                Claim::Handle(handle) => {
                    recorded.replace(Some((*handle).clone()));
                    Ok(())
                }
                Claim::Slice(_) => panic!("a group has no slice to claim"),
            },
        );
        let unit = made.expect("a group with swap inherited is made");
        let group = rustix::process::getpgid(None).expect("this process's group");
        let Handle::Group { leader } = unit.handle() else {
            panic!("a group's handle");
        };
        assert_eq!(
            leader.pid as i32,
            group.as_raw_nonzero().get(),
            "named by the group's leader"
        );
        assert_eq!(
            recorded.take().as_ref(),
            Some(unit.handle()),
            "recorded first"
        );
        assert_eq!(unit.kind(), Kind::Group);
        assert!(!unit.parallel(), "trees in one group cannot retire apart");
        assert_eq!(unit.applied(), &Applied::not_asked());
        assert_eq!(unit.dir(), None);
        assert!(unit.evidence().is_none());
        assert!(unit.target(0).is_none());
        assert_eq!(unit.close(), Ok(()));
        return;
    }
    let test = concat!(
        module_path!(),
        "::the_group_backend_names_the_group_this_process_runs_in_for_a_run_with_swap_inherited"
    )
    .trim_start_matches("fastgate_exec::");
    let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args(["--exact", test, "--nocapture"])
        .env(GROUP_CHILD, "1")
        .output()
        .expect("run the group child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{stdout}{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
