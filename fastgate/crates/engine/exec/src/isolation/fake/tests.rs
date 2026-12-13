use super::*;
use crate::capabilities::{Enforcement, Kind, Probed};
use crate::isolation::spec::UnitSpec;
use crate::isolation::types::CpuClass;
use std::time::{Duration, Instant};

#[test]
fn a_selection_names_a_profile_and_the_faults_it_can_show() {
    let driver = Driver::parse("fake:macos,escape-one,policed-over,escape-one").expect("parsed");
    assert_eq!(driver.profile(), Profile::Macos);
    assert!(driver.shows(Fault::EscapeOne) && driver.shows(Fault::PolicedOver));
    assert!(!driver.shows(Fault::CapKill));
    for profile in Profile::ALL {
        let parsed = Driver::parse(&format!("fake:{}", profile.name())).expect("each profile");
        assert_eq!(parsed.profile(), profile);
    }
    for fault in Fault::ALL {
        let showing = Profile::ALL
            .into_iter()
            .filter(|profile| Driver::new(*profile, &[fault]).is_ok())
            .count();
        assert!(showing > 0, "{} is shown by no profile", fault.name());
        let parsed = Profile::ALL.into_iter().find_map(|profile| {
            Driver::parse(&format!("fake:{},{}", profile.name(), fault.name())).ok()
        });
        assert!(parsed.is_some_and(|driver| driver.shows(fault)));
    }
}

#[test]
fn a_selection_that_names_nothing_real_or_a_fault_its_profile_cannot_show_is_refused() {
    for bad in [
        "macos",
        "fake:",
        "fake:solaris",
        "fake:macos,cap-kill",
        "fake:linux-group,policed-over",
        "fake:linux-systemd,cpu-refused",
        "fake:windows,no-such-fault",
    ] {
        assert!(Driver::parse(bad).is_err(), "{bad}");
    }
}

#[test]
fn each_profile_declares_the_backend_it_imitates() {
    for profile in Profile::ALL {
        let declared = profile.declared();
        assert_eq!(declared.backend, profile.kind());
        assert_eq!(declared.kill, profile.kind().kill());
        assert_eq!(declared.retirement, profile.kind().retirement());
        assert_eq!(declared.escape, profile.kind().escape());
        assert_eq!(declared.polite_stop, profile.kind().polite_stop());
        assert_eq!(declared.parallel, profile.kind() != Kind::Group);
    }
    assert_eq!(
        Profile::Macos.declared().memory_cap,
        Probed::Known(Enforcement::Policed {
            every: Duration::from_millis(100)
        })
    );
    assert_eq!(
        Profile::Windows.declared().memory_cap,
        Probed::Known(Enforcement::Kernel)
    );
}

/// The fake refuses what the real Linux backends refuse.
#[test]
fn a_fake_refuses_what_the_real_backend_refuses() {
    let run = || UnitSpec::run("fixture", Instant::now());
    let systemd = Driver::new(Profile::LinuxSystemd, &[]).expect("driver");
    let group = Driver::new(Profile::LinuxGroup, &[]).expect("driver");
    let refused = |driver: &Driver, nested: bool, spec: &UnitSpec| {
        matches!(
            driver.refusal(nested, spec),
            Some(crate::isolation::CreateFault::Unsubmitted(_))
        )
    };
    let mut target = run();
    target.name.level = crate::isolation::spec::Level::Target(0);
    target.swap_off = false;
    assert!(!refused(&systemd, true, &target));
    assert!(!refused(&group, true, &target));
    for profile in Profile::ALL {
        let driver = Driver::new(profile, &[]).expect("driver");
        let mut capped = target.clone();
        capped.memory = Some(1 << 30);
        assert!(refused(&driver, true, &capped), "{profile:?} nested a cap");
        let mut weighted = target.clone();
        weighted.cpu = Some(CpuClass::Edit);
        assert!(
            refused(&driver, true, &weighted),
            "{profile:?} nested a weight"
        );
    }
    assert!(
        refused(&group, true, &run().swap_inherited()),
        "a lease in a group"
    );
    assert!(refused(&group, false, &run()), "a group with swap off");
    assert!(!refused(&group, false, &run().swap_inherited()));
    let mut capped = run().swap_inherited();
    capped.memory = Some(1 << 30);
    assert!(refused(&group, false, &capped), "a group with a cap");
    assert!(
        refused(&systemd, false, &run().swap_inherited()),
        "a slice with swap on"
    );
    assert!(!refused(&systemd, false, &run()));
    assert!(
        !refused(&systemd, true, &run()),
        "a lease nested in a slice"
    );
}

/// The systemd fake refuses a run's own unit exactly where the real slice's creation does, with
/// its words, over one table of specs: the real slice's creation is asked each refused spec and
/// refuses it before it records or submits anything.
#[test]
fn a_systemd_fake_refuses_a_run_slice_as_the_real_creation_does() {
    use crate::isolation::spec::Level;
    let driver = Driver::new(Profile::LinuxSystemd, &[]).expect("driver");
    let run = || UnitSpec::run("fixture", Instant::now());
    let mut specs = vec![("a plain run", run()), ("swap on", run().swap_inherited())];
    let mut ask = |what: &'static str, change: fn(&mut UnitSpec)| {
        let mut spec = run();
        change(&mut spec);
        specs.push((what, spec));
    };
    ask("a memory cap", |s| s.memory = Some(1 << 30));
    ask("a soft line", |s| s.memory_soft = Some(1 << 29));
    ask("a CPU weight", |s| s.cpu = Some(CpuClass::Suite));
    ask("I/O accounting", |s| s.io_accounting = true);
    ask("a target's level", |s| s.name.level = Level::Target(0));
    let words = |fault: Option<crate::isolation::CreateFault>| fault.map(|f| f.why().to_owned());
    for (what, spec) in &specs {
        let real = words(crate::isolation::unit::refuse_slice(spec).err());
        assert_eq!(words(driver.refusal(false, spec)), real, "{what}");
        if real.is_some() {
            let recorded = std::cell::Cell::new(false);
            let made = crate::isolation::unit::create_slice(None, spec, &|_| {
                recorded.set(true);
                Ok(())
            });
            assert_eq!(words(made.err()), real, "{what}: the real creation");
            assert!(!recorded.get(), "{what}: nothing was recorded");
        }
    }
    assert_eq!(words(driver.refusal(false, &run())), None);
}

#[test]
fn a_tag_names_its_own_unit_and_every_unit_it_nests_in() {
    assert!(scan::names("/3/17", 3));
    assert!(scan::names("/3/17", 17));
    assert!(!scan::names("/3/17", 7));
    assert!(!scan::names("/3/17", 1));
    assert!(!scan::names("", 3));
}

/// Set in the child that picks its host backend, because the pick is made once per process.
const HOST_CHILD: &str = "FG_TEST_FAKE_HOST_CHILD";

#[test]
fn the_host_backend_is_the_fake_a_test_selects() {
    let name = concat!(
        module_path!(),
        "::the_host_backend_is_the_fake_a_test_selects"
    )
    .trim_start_matches("fastgate_exec::");
    match std::env::var(HOST_CHILD).as_deref() {
        Ok("good") => {
            let host = crate::isolation::Backend::host().expect("the selected fake");
            assert_eq!(host.kind(), Kind::Darwin);
            assert_eq!(host.declared(), Profile::Macos.declared());
            return;
        }
        Ok("bad") => {
            let err = crate::isolation::Backend::host().expect_err("no such profile");
            assert!(err.contains("solaris"), "{err}");
            return;
        }
        _ => {}
    }
    for (role, selection) in [("good", "fake:macos"), ("bad", "fake:solaris")] {
        let mut child = std::process::Command::new(std::env::current_exe().expect("test binary"));
        child
            .args(["--exact", name, "--nocapture"])
            .env(HOST_CHILD, role)
            .env(SELECT_ENV, selection);
        let output = crate::isolation::group::tree::with_parallel_children(|| child.output())
            .expect("the child lease")
            .expect("run the child");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{role}: {stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
