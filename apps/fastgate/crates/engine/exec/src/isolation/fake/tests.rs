use super::*;
use crate::capabilities::{Enforcement, Kind, Limit, NotApplied, Probed};
use crate::isolation::spec::UnitSpec;
use crate::isolation::types::CpuClass;
use std::path::{Path, PathBuf};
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

#[test]
fn an_unread_probe_is_never_the_best_value() {
    let driver = Driver::new(Profile::LinuxSystemd, &[Fault::ProbeUnread]).expect("driver");
    let declared = driver.declared();
    for probed in [
        &declared.memory_cap,
        &declared.memory_soft,
        &declared.swap_off,
        &declared.cpu_weight,
        &declared.write_cap,
    ] {
        assert!(matches!(probed, Probed::Unread(_)), "{probed:?}");
    }
    let mut spec = UnitSpec::run("fixture", Instant::now());
    spec.memory = Some(1 << 30);
    assert!(matches!(
        driver.applied(&spec).memory,
        Limit::NotApplied {
            why: NotApplied::Unverified { .. },
            ..
        }
    ));
}

#[test]
fn a_refused_cpu_weight_reads_back_refused_with_the_os_words() {
    let mut spec = UnitSpec::run("fixture", Instant::now());
    spec.cpu = Some(CpuClass::Edit);
    let plain = Driver::new(Profile::Windows, &[]).expect("driver");
    assert_eq!(plain.applied(&spec).cpu_weight, Limit::Kernel(5));
    let refused = Driver::new(Profile::Windows, &[Fault::CpuRefused]).expect("driver");
    assert!(matches!(
        refused.applied(&spec).cpu_weight,
        Limit::NotApplied { asked: 5, why: NotApplied::Refused { os } } if os.contains("error 50")
    ));
}

#[test]
fn a_tag_names_its_own_unit_and_every_unit_it_nests_in() {
    assert!(scan::names("/3/17", 3));
    assert!(scan::names("/3/17", 17));
    assert!(!scan::names("/3/17", 7));
    assert!(!scan::names("/3/17", 1));
    assert!(!scan::names("", 3));
}

/// A crate tested alone builds this one with only its own features, and a shipped build must
/// never hold a test switch: no crate takes `test-isolation`, which adds the fake backend, or
/// `test-link`, which lets the environment pick the worker link, outside its dev-dependencies, and
/// no crate turns either on by default.
#[test]
fn no_shipped_build_turns_a_test_switch_on() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates folder");
    let manifests: Vec<PathBuf> = std::fs::read_dir(crates)
        .expect("crates")
        .map(|group| group.expect("group").path())
        .filter(|group| group.is_dir())
        .flat_map(|group| std::fs::read_dir(group).expect("group folder"))
        .map(|entry| entry.expect("crate").path().join("Cargo.toml"))
        .filter(|manifest| manifest.is_file())
        .collect();
    assert!(
        manifests.len() > 10,
        "read too few manifests: {manifests:?}"
    );
    for manifest in manifests {
        let text = std::fs::read_to_string(&manifest).expect("manifest");
        let doc: toml::Table = toml::from_str(&text).expect("a TOML manifest");
        let shipped: Vec<String> = ["dependencies", "build-dependencies"]
            .iter()
            .filter_map(|table| doc.get(*table).and_then(|deps| deps.as_table()))
            .chain(
                doc.get("target")
                    .and_then(|targets| targets.as_table())
                    .into_iter()
                    .flat_map(|targets| targets.values())
                    .filter_map(|target| target.get("dependencies"))
                    .filter_map(|deps| deps.as_table()),
            )
            .flat_map(|deps| deps.values())
            .map(text_of)
            .collect::<Vec<_>>();
        let default = doc
            .get("features")
            .and_then(|features| features.get("default"))
            .map(text_of)
            .unwrap_or_default();
        for switch in ["test-isolation", "test-link"] {
            assert!(
                !shipped.iter().any(|dep| dep.contains(switch)),
                "{} ships {switch}",
                manifest.display()
            );
            assert!(
                !default.contains(switch),
                "{} turns {switch} on by default",
                manifest.display()
            );
        }
    }
}

fn text_of(value: &toml::Value) -> String {
    value.to_string()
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
