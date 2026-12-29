//! A user manager can run a last copy before logout. No process stays
//! behind between the successful start and the stop of the oneshot.

use super::bus::{self, MANAGER, Method, ROOT};
use std::time::{Duration, Instant};
use zbus::Variant;

pub const NAME: &str = "fastgate-save-ram.service";
pub const PROGRAM: &str = "fastgate-save-ram";

pub fn armed() -> Result<bool, String> {
    bus::holds(NAME, Instant::now() + Duration::from_millis(100))
}

pub fn set(needed: bool) -> Result<(), String> {
    if armed()? == needed {
        return Ok(());
    }
    let end = Instant::now() + Duration::from_millis(100);
    if !needed {
        let stop = Method {
            object: ROOT,
            interface: MANAGER,
            name: "StopUnit",
        };
        return bus::call(stop, &(NAME, "replace"), end)
            .map(drop)
            .map_err(|e| e.to_string());
    }
    let own = fastgate_base::own_program::own().map_err(|e| e.to_string())?;
    let exe = own.path.to_str().ok_or("no installed program path")?;
    let properties = vec![
        ("Description", Variant::from("Save fastgate RAM builds")),
        ("Type", Variant::from("oneshot")),
        ("RemainAfterExit", Variant::from(true)),
        ("CollectMode", Variant::from("inactive-or-failed")),
        ("TimeoutStopUSec", Variant::from(30_000_000u64)),
        ("After", Variant::from(vec!["basic.target"])),
        ("Before", Variant::from(vec!["exit.target"])),
        ("Conflicts", Variant::from(vec!["exit.target"])),
        (
            "ExecStart",
            Variant::from(vec![("/usr/bin/true", vec!["true"], false)]),
        ),
        ("ExecStop", Variant::from(vec![(exe, vec![PROGRAM], false)])),
    ];
    bus::start_unit(NAME, properties, end).map_err(|e| e.to_string())
}
