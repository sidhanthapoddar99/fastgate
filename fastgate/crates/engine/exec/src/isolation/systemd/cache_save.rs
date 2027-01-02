//! The user manager wakes a saver at idle time or logout. No process
//! needs to stay behind while the cache is warm.

use super::bus::{self, MANAGER, Method, ROOT};
use std::path::Path;
use std::time::{Duration, Instant};
use zbus::Variant;

pub const NAME: &str = "fastgate-save-ram.service";
pub const PROGRAM: &str = "fastgate-save-ram";

fn deadline() -> Instant {
    Instant::now() + Duration::from_millis(100)
}

pub fn armed() -> Result<bool, String> {
    bus::holds(NAME, deadline())
}

pub fn set(needed: bool) -> Result<(), String> {
    if armed()? == needed {
        return Ok(());
    }
    let end = deadline();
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
        ("Description", Variant::from("Save the fastgate RAM cache")),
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

pub const IDLE_PROGRAM: &str = "fastgate-empty-ram";

/// An earlier wake-up can schedule the next one while its service is
/// still running. Give each pair its own name so the two cannot collide.
pub fn schedule_idle(
    delay: Duration,
    home: &Path,
    mut environment: Vec<String>,
) -> Result<(), String> {
    let own = fastgate_base::own_program::own().map_err(|e| e.to_string())?;
    let exe = own.path.to_str().ok_or("no installed program path")?;
    let home = home.to_str().ok_or("unrepresentable fastgate home")?;
    environment.push(format!("FASTGATE_HOME={home}"));
    let us = u64::try_from(delay.as_micros()).map_err(|_| "idle delay too long")?;
    let name = format!("{IDLE_PROGRAM}-{}", fastgate_base::RunId::generate());
    let timer = format!("{name}.timer");
    let service = format!("{name}.service");
    let schedule = vec![
        ("TimersMonotonic", Variant::from(vec![("OnActiveSec", us)])),
        ("AccuracyUSec", Variant::from(1_000_000u64)),
        ("RemainAfterElapse", Variant::from(false)),
        ("CollectMode", Variant::from("inactive-or-failed")),
    ];
    let saver = vec![
        (
            "Description",
            Variant::from("Release idle fastgate RAM cache entries"),
        ),
        ("Type", Variant::from("oneshot")),
        ("CollectMode", Variant::from("inactive-or-failed")),
        ("Environment", Variant::from(environment)),
        (
            "ExecStart",
            Variant::from(vec![(exe, vec![IDLE_PROGRAM], false)]),
        ),
    ];
    let mut units = bus::submission(&timer, schedule);
    units.3.push((&service, saver));
    bus::start(units, deadline()).map_err(|e| e.to_string())
}
