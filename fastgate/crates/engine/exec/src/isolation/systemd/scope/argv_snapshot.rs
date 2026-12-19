//! The exact words a target's scope start hands to `systemd-run`, and the startup shell a child
//! runs without a slice, pinned for a fixed run in `argv_snapshot/<io>.txt`: one file per answer
//! of "does the manager delegate `io`", because that answer adds a property.
//! The `busctl` call that makes a run's slice is pinned in `argv_snapshot/run-slice.txt`, with its
//! live values masked: the call's remaining timeout and the claim's random nonce. Its environment
//! is the manager's, which the lease slice's snapshot pins. `FASTGATE_WRITE_GOLDEN=1` writes the files again after a deliberate change.

use super::*;
use std::fmt::Write as _;

fn fixed_run() -> RunSlice {
    let id = "20261210-0000-fixture";
    let name = name::slice_unit(Some("app-qfixture"), &name::component('r', id));
    RunSlice {
        dir: PathBuf::from("/sys/fs/cgroup/fixture-manager/app.slice/app-qfixture.slice")
            .join(&name),
        claim: SliceClaim::new(&name, id).expect("claim"),
        bind_scope: None,
        pin: None,
        name,
    }
}

fn render(out: &mut String, title: &str, words: Result<Vec<String>, String>) {
    let _ = writeln!(out, "== {title}");
    crate::snapshot::startup_words(out, &words.expect("a prefix"));
    out.push('\n');
}

fn snapshot() -> String {
    let run = fixed_run();
    let marker = Path::new("/fixture/marker");
    let names = ["CARGO_TARGET_DIR", "RUSTFLAGS"];
    let mut out = String::new();
    let target = run.target(3);
    render(
        &mut out,
        "target scope, no variables",
        startup_prefix(Some(&target), marker, &[], Environment::default()),
    );
    let part = run.target(4);
    let isolated = Environment {
        isolated: true,
        ..Environment::default()
    };
    render(
        &mut out,
        "start in a slice",
        startup_prefix(Some(&part), marker, &names, Environment::default()),
    );
    render(
        &mut out,
        "isolated start in a slice",
        startup_prefix(Some(&part), marker, &names, isolated),
    );
    render(
        &mut out,
        "start without a slice",
        startup_prefix(None, marker, &names, Environment::default()),
    );
    render(
        &mut out,
        "isolated start without a slice",
        startup_prefix(None, marker, &names, isolated),
    );
    out
}

#[test]
fn a_target_scope_starts_with_the_pinned_words() {
    let io = if io_available() { "io" } else { "no-io" };
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/isolation/systemd/scope/argv_snapshot")
        .join(format!("{io}.txt"));
    crate::snapshot::check(path, &snapshot(), "the words a target scope starts with");
}

/// The run slice's start call as words, with its live values masked.
fn run_slice_snapshot() -> String {
    let run = fixed_run();
    let deadline = Instant::now() + std::time::Duration::from_secs(30);
    let cmd = super::start::transient_command(&run.claim, None, deadline);
    let mut out = String::from("== run slice start\n");
    let _ = writeln!(
        out,
        "program {}",
        crate::snapshot::manager_program(cmd.get_program())
    );
    for arg in cmd.get_args() {
        let arg = arg.to_string_lossy();
        let word = if arg.starts_with("--timeout=") {
            "--timeout=<remaining>".to_owned()
        } else if let Some(rest) = arg.strip_prefix("fast-gate runner ") {
            let logical = rest.split_once(' ').map_or("", |(_, logical)| logical);
            format!("fast-gate runner <nonce> {logical}")
        } else {
            arg.into_owned()
        };
        let _ = writeln!(out, "| {word}");
    }
    out
}

#[test]
fn the_run_slice_starts_with_the_pinned_busctl_call() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/isolation/systemd/scope/argv_snapshot/run-slice.txt");
    crate::snapshot::check(path, &run_slice_snapshot(), "the run slice start call");
}

#[test]
fn bound_run_slice_includes_binds_to_and_after_properties() {
    let run = fixed_run();
    let deadline = Instant::now() + std::time::Duration::from_secs(30);
    let cmd = super::start::transient_command(&run.claim, Some("lfixture.scope"), deadline);
    let words: Vec<String> = cmd
        .get_args()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    assert!(
        words
            .windows(4)
            .any(|w| w == ["BindsTo", "as", "1", "lfixture.scope"]),
        "{words:?}"
    );
    assert!(
        words
            .windows(4)
            .any(|w| w == ["After", "as", "1", "lfixture.scope"]),
        "{words:?}"
    );
}

#[test]
fn launcher_scope_binds_only_matching_fastgate_lease_scope() {
    let lease = crate::isolation::systemd::lease::Slice::for_run(
        &fastgate_base::RunId::new("bind-scope-check").expect("run id"),
    );
    let matching = lease.dir().join(&lease.scope);
    assert_eq!(
        super::launcher_scope_in(&lease.dir(), &matching),
        Some(lease.scope.clone())
    );
    let foreign_parent = Path::new("/sys/fs/cgroup/user.slice/app.slice");
    let foreign_scope = foreign_parent.join("vte-spawn-1234.scope");
    assert_eq!(
        super::launcher_scope_in(foreign_parent, &foreign_scope),
        None
    );
    let wrong_sibling = lease.dir().join("other.scope");
    assert_eq!(super::launcher_scope_in(&lease.dir(), &wrong_sibling), None);
}
