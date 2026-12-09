//! The exact words a target's scope start hands to `systemd-run`, and the startup shell a child
//! runs without a slice, pinned for a fixed run in `argv_snapshot/<io>.txt`: one file per answer
//! of "does the manager delegate `io`", because that answer adds a property.
//! `FASTGATE_WRITE_GOLDEN=1` writes the file again after a deliberate change.

use super::*;
use std::fmt::Write as _;

fn fixed_run() -> RunSlice {
    let id = "20261210-0000-fixture";
    let name = name::slice_unit(Some("app-qfixture"), &name::component('r', id));
    RunSlice {
        dir: PathBuf::from("/sys/fs/cgroup/fixture-manager/app.slice/app-qfixture.slice")
            .join(&name),
        claim: SliceClaim::new(&name, Some(id)).expect("claim"),
        pin: None,
        name,
    }
}

fn render(out: &mut String, title: &str, words: Result<Vec<String>, String>) {
    let _ = writeln!(out, "== {title}");
    for word in words.expect("a prefix") {
        for line in word.lines() {
            let _ = writeln!(out, "| {line}");
        }
        out.push_str("--\n");
    }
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
        target.prefix(marker, &[]),
    );
    render(
        &mut out,
        "target scope, two variables",
        target.prefix(marker, &names),
    );
    let part = run.target(4);
    render(
        &mut out,
        "start in a slice",
        start_prefix(Some(&part), marker, &names),
    );
    render(
        &mut out,
        "isolated start in a slice",
        start_isolated_prefix(Some(&part), marker, &names),
    );
    render(
        &mut out,
        "start without a slice",
        start_prefix(None, marker, &names),
    );
    render(
        &mut out,
        "isolated start without a slice",
        start_isolated_prefix(None, marker, &names),
    );
    out
}

#[test]
fn a_target_scope_starts_with_the_pinned_words() {
    let io = if io_available() { "io" } else { "no-io" };
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/isolation/systemd/scope/argv_snapshot")
        .join(format!("{io}.txt"));
    let now = snapshot();
    if std::env::var_os("FASTGATE_WRITE_GOLDEN").is_some() {
        std::fs::create_dir_all(path.parent().expect("folder")).expect("snapshot folder");
        std::fs::write(&path, &now).expect("write the snapshot");
        return;
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_else(|why| {
        panic!(
            "no argv snapshot for a manager with these facts ({}): {why}. Record it on unchanged \
             code with FASTGATE_WRITE_GOLDEN=1",
            path.display()
        )
    });
    assert!(
        committed == now,
        "the words a target scope starts with changed from {}:\n{now}",
        path.display()
    );
}
