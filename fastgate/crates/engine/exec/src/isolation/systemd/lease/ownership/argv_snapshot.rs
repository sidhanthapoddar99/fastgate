//! What a run's slice and launcher scope send to the user manager: the arguments of the call that
//! makes each. They are pinned for a fixed set of inputs in `argv_snapshot/words.txt`.
//! `FASTGATE_WRITE_GOLDEN=1` writes the file again after a deliberate change.

use super::*;
use crate::isolation::systemd::lease::{EDIT_WEIGHT, SUITE_WEIGHT};
use crate::isolation::systemd::scope::name as units;
use std::fmt::Write as _;
use std::path::PathBuf;

/// A slice named the way `Slice::for_run_at` names one, from a fixed key and a fixed caller cgroup.
fn fixed_slice() -> Slice {
    let own = Path::new(
        "/sys/fs/cgroup/user.slice/user-1000.slice/user@1000.service/app.slice/app-fixture.scope",
    );
    let unit = units::component('q', "fixture/1/2/3");
    let (name, rel) = super::super::run_placement(Some(own), &unit);
    Slice {
        scope: super::super::scope_unit(&name),
        dir: PathBuf::from("/sys/fs/cgroup/fixture-manager").join(rel),
        name,
    }
}

/// The arguments of the call that starts `unit` in GVariant text form, one property a line.
fn call(unit: &str, properties: Properties<'_>) -> String {
    let body = bus::submission(unit, properties);
    let text = zbus::Variant::from(zbus::Structure::from(body)).to_string();
    format!("{}\n", text.replace("), (", "),\n("))
}

fn snapshot() -> String {
    let slice = fixed_slice();
    let claim = description("fixture+1.ack");
    let mut out = format!("slice: {}\nscope: {}\n\n", slice.name, slice.scope);
    for (title, bytes, weight, high) in [
        (
            "edit weight, no high line",
            1 << 30,
            EDIT_WEIGHT,
            MemoryHigh::Unlimited,
        ),
        (
            "suite weight, no high line",
            1 << 30,
            SUITE_WEIGHT,
            MemoryHigh::Unlimited,
        ),
        (
            "edit weight, gate high line",
            3 << 30,
            EDIT_WEIGHT,
            MemoryHigh::Gate,
        ),
    ] {
        let properties = created_properties(&claim, bytes, weight, high);
        let _ = writeln!(out, "== slice: {title}");
        out.push_str(&call(&slice.name, properties));
        out.push('\n');
    }
    for (title, cap, count_io) in [
        ("memory cap", Some(1 << 30), false),
        ("memory cap, a manager with io", Some(1 << 30), true),
        ("no memory cap", None, false),
    ] {
        let properties = slice.scope_properties(&claim, 4242, cap, count_io);
        let _ = writeln!(out, "== scope: {title}");
        out.push_str(&call(&slice.scope, properties));
        out.push('\n');
    }
    out
}

#[test]
fn the_run_slice_and_launcher_scope_send_the_pinned_words() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/isolation/systemd/lease/ownership/argv_snapshot/words.txt");
    crate::snapshot::check(path, &snapshot(), "the words sent to the user manager");
}
