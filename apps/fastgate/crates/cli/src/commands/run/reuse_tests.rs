//! The run's reuse decision with no flag: on for a target whose settings allow it, with a trace
//! only on request, and the checkout taken exclusively only then.

use super::{Guard, machine, ordinary_cache::Hold, result_reuse, reuse_off, trace_undeclared};
use crate::runview::cache::{Off, bypass};

fn matches(args: &[&str]) -> clap::ArgMatches {
    let mut all = crate::frame::tree::tree()
        .try_get_matches_from(["fastgate", "run"].into_iter().chain(args.iter().copied()))
        .expect("the run's command line");
    all.remove_subcommand().expect("the run command").1
}

fn project(text: &str) -> (tempfile::TempDir, fastgate_config::Loaded) {
    let dir = tempfile::tempdir().expect("project");
    let path = dir.path().join("fastgate.toml");
    std::fs::write(&path, text).expect("config");
    let opts = fastgate_config::LoadOptions::files_only(fastgate_config::Find::File(path));
    let loaded = fastgate_config::load(&opts).expect("project loaded");
    (dir, loaded)
}

#[test]
fn a_guarded_run_with_no_flag_reuses_and_cache_asks_for_a_trace() {
    let reuse =
        |args: &[&str]| result_reuse(bypass(&matches(args), false), false, &Guard::Required);
    for args in [&[][..], &["--cache"]] {
        assert!(reuse(args), "{args:?}");
    }
    let (_dir, plain) = project("");
    let (_dir, deterministic) =
        project("[project]\ndeterministic-apart-from-traced-inputs = true\n");
    assert!(!trace_undeclared(&matches(&[]), &plain));
    assert!(trace_undeclared(&matches(&["--cache"]), &plain));
    assert!(trace_undeclared(&matches(&[]), &deterministic));
    for args in [&["--no-cache"][..], &["--rerun"], &["--filter", "x"]] {
        assert!(!reuse(args), "{args:?}");
    }
    assert!(!result_reuse(None, false, &Guard::Off));
    assert!(!result_reuse(None, true, &Guard::Required), "an audit");
    assert!(
        !result_reuse(bypass(&matches(&[]), true), false, &Guard::Required),
        "a landing"
    );
}

#[test]
fn only_a_target_whose_settings_allow_reuse_asks_for_the_whole_checkout() {
    let (_dir, loaded) = project(
        r#"
[step.prep]
command = ["true"]

[target.plain]
runner = "command"
command = ["true"]

[target.declared]
runner = "command"
command = ["true"]
cache-inputs = "declared"

[target.prepared]
runner = "command"
command = ["true"]
needs = ["prep"]
"#,
    );
    let any = |targets: &[&str], trace| {
        let targets: Vec<String> = targets.iter().map(|name| (*name).into()).collect();
        machine::any_eligible(&loaded, &targets, trace)
    };
    assert!(any(&["declared"], false), "declared inputs need no trace");
    assert!(
        !any(&["plain"], false),
        "a target with no declared inputs needs a trace"
    );
    let why = machine::ineligible(&loaded, "plain", false);
    assert!(
        why.contains("declares no cache-inputs") && why.contains("--cache"),
        "{why}"
    );
    assert!(any(&["plain"], true));
    assert!(any(&["prepared", "plain"], true));
    assert!(!any(&["prepared"], true));
    assert_eq!(
        machine::ineligible(&loaded, "prepared", true),
        "a needed prepare step has no reusable private-output input contract"
    );
}

#[test]
fn the_hold_on_the_checkout_names_why_an_eligible_run_reuses_nothing() {
    let dir = tempfile::tempdir().expect("lock folder");
    let lock = || {
        let file = std::fs::File::create(dir.path().join("lock")).expect("lock file");
        file.try_lock_shared().expect("an unheld lock");
        fastgate_home::flock::FileLock::from_locked(file)
    };
    let off = |hold: &Hold, eligible| reuse_off(Guard::Required, None, hold, eligible);
    assert_eq!(off(&Hold::Exclusive { lock: lock() }, true), None);
    assert_eq!(
        off(&Hold::Shared { _lock: lock() }, true),
        Some(Off::CheckoutBusy)
    );
    assert_eq!(
        off(&Hold::Shared { _lock: lock() }, false),
        None,
        "each target says why"
    );
    assert_eq!(off(&Hold::Enclosed, true), Some(Off::InsideHolder));
    assert_eq!(off(&Hold::Outside, false), Some(Off::NoCheckout));
    assert_eq!(
        reuse_off(Guard::Off, None, &Hold::Exclusive { lock: lock() }, true),
        Some(Off::Guard)
    );
}
