//! The exact words of the startup shell a child runs, in a slice and without one, pinned for a
//! fixed run in `argv_snapshot/words.txt`. The arguments of the call that makes a run's slice are pinned in
//! `argv_snapshot/run-slice.txt`, with the claim's random nonce masked, and those of the call that
//! makes a command's scope in `argv_snapshot/command-scope.txt`. `FASTGATE_WRITE_GOLDEN=1` writes the files again after a deliberate change.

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
fn a_command_starts_with_the_pinned_words() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/isolation/systemd/scope/argv_snapshot/words.txt");
    crate::snapshot::check(path, &snapshot(), "the words a command starts with");
}

/// The arguments of the call that puts a command in a scope of its target's slice.
#[test]
fn a_commands_scope_starts_with_the_pinned_call() {
    let target = fixed_run().target(3);
    let mut out = String::new();
    for (title, count_io) in [("writes not counted", false), ("writes counted", true)] {
        let properties = target.scope_properties("fastgate fixture/3", 4242, count_io);
        let body = bus::submission("wfixture.scope", properties);
        let text = zbus::Variant::from(zbus::Structure::from(body)).to_string();
        let _ = writeln!(out, "== {title}\n{}\n", text.replace("), (", "),\n("));
    }
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/isolation/systemd/scope/argv_snapshot/command-scope.txt");
    crate::snapshot::check(path, &out, "the command scope start call");
}

/// The arguments of the run slice's start call in GVariant text form, one property a line.
fn run_slice_snapshot(bind_scope: Option<&str>) -> String {
    let claim = fixed_run().claim;
    let description = claim.description();
    let nonce = description
        .strip_prefix("fast-gate runner ")
        .and_then(|rest| rest.split_once(' '))
        .map_or("", |(nonce, _)| nonce);
    let properties = super::start::slice_properties(&description, bind_scope);
    let body = bus::submission(claim.name(), properties);
    let text = zbus::Variant::from(zbus::Structure::from(body)).to_string();
    format!(
        "{}\n",
        text.replace(nonce, "<nonce>").replace("), (", "),\n(")
    )
}

#[test]
fn the_run_slice_starts_with_the_pinned_call() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/isolation/systemd/scope/argv_snapshot/run-slice.txt");
    crate::snapshot::check(path, &run_slice_snapshot(None), "the run slice start call");
}

#[test]
fn bound_run_slice_includes_binds_to_and_after_properties() {
    let call = run_slice_snapshot(Some("lfixture.scope"));
    for relation in ["BindsTo", "After"] {
        let property = format!("(\"{relation}\", <[\"lfixture.scope\"]>)");
        assert!(call.contains(&property), "{call}");
    }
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
