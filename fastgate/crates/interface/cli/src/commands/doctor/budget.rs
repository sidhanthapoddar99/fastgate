use clap::ArgMatches;
use fastgate_analyze::RamBudget;
use fastgate_base::format::bytes;
use fastgate_queue::builds::{self, Budget, Holding, Inventory};
use fastgate_queue::{Store, machine};
use fastgate_store::Area;
use fastgate_workspace::config::form::keys::home::Home;
use fastgate_workspace::config::global::RamSection;
use serde::Serialize;
use std::fmt::Write;

const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;
const FIRST_GRANT: u64 = 4 * GIB;
/// A busy cache with less keeps writing its files back to disk.
const SMALLEST_GIB: u64 = 8;

#[derive(Debug, Serialize)]
pub(super) struct Report {
    #[serde(skip)]
    pub reserve: serde_json::Value,
    pub shutdown_unit: Option<&'static str>,
    pub mode: &'static str,
    pub configured_bytes: Option<u64>,
    pub effective_bytes: Option<u64>,
    pub budget_source: Option<&'static str>,
    pub occupied_bytes: Option<u64>,
    pub reserved_growth_bytes: Option<u64>,
    pub rust: Option<builds::UsagePart>,
    pub recipes: Option<builds::UsagePart>,
    pub checkouts: Vec<Holding>,
    pub retained_per_checkout_bytes: Option<u64>,
    pub active_grant_bytes: Option<u64>,
    pub requested_checkouts: u32,
    pub proposed_checkouts: u32,
    pub proposed_bytes: Option<u64>,
    pub config: Option<String>,
    pub source: Option<&'static str>,
    pub note: Option<String>,
}

pub(in crate::commands) fn disk_advice(budget: u64, total: u64, mount: &str) -> Option<String> {
    (total > 0 && budget > total).then(|| {
        format!(
            "{mount} holds {}. Run sudo mount -o remount,size={}G {mount} to enlarge it.",
            bytes(total),
            budget.div_ceil(GIB)
        )
    })
}

impl Report {
    fn empty(config: &RamSection, checkouts: u32) -> Self {
        Self {
            reserve: serde_json::Value::Null,
            shutdown_unit: None,
            mode: if config.budget.is_some() {
                "configured"
            } else {
                "disk"
            },
            configured_bytes: None,
            effective_bytes: None,
            budget_source: None,
            occupied_bytes: None,
            reserved_growth_bytes: None,
            rust: None,
            recipes: None,
            checkouts: Vec::new(),
            retained_per_checkout_bytes: None,
            active_grant_bytes: None,
            requested_checkouts: checkouts,
            proposed_checkouts: 0,
            proposed_bytes: None,
            config: None,
            source: None,
            note: None,
        }
    }

    pub(super) fn observe(args: &ArgMatches) -> Result<Self, crate::frame::spec::Failure> {
        let home = fastgate_store::locate()?;
        let global = fastgate_workspace::config::load_global(&home.path)
            .map_err(crate::frame::spec::Failure)?;
        let ram = &global.global.ram;
        let checkouts = args.get_one::<u32>("ram-checkouts").copied().unwrap_or(1);
        let mut result = Self::empty(ram, checkouts);
        result.reserve = crate::runview::output::reserve(&global.global.reserve);
        if let Some(why) = builds::NOT_OFFERED {
            result.mode = "disk";
            result.note = Some(why.into());
        } else if let Err(why) = result.fill(args, &home.path, &global.global) {
            result.add_note(why);
        }
        Ok(result)
    }

    fn add_note(&mut self, why: String) {
        self.note = Some(match self.note.take() {
            Some(first) => format!("{first} {why}"),
            None => why,
        });
    }

    fn fill(
        &mut self,
        args: &ArgMatches,
        home: &std::path::Path,
        global: &Home,
    ) -> Result<(), String> {
        let seen = machine::probe().map_err(|d| d.cause)?;
        let limits = crate::commands::queue::limits(&global.reserve).map_err(|d| d.cause)?;
        let budget = crate::commands::queue::ram_budget(&global.ram, || Ok(seen.memory_total))?;
        self.record_budget(budget);
        self.shutdown_unit = builds::shutdown_unit();
        let store = Store::existing(&Area::Queue.path(home)).map_err(|d| d.cause)?;
        let mut inventory = builds::inventory(store.as_ref()).map_err(|e| e.to_string())?;
        self.note = disk_advice(budget.bytes(), inventory.tmpfs_total_bytes, inventory.mount);
        self.occupied_bytes = Some(inventory.usage.total.occupied_bytes);
        self.reserved_growth_bytes = Some(inventory.usage.total.reserved_growth_bytes);
        self.rust = Some(inventory.usage.rust);
        self.recipes = Some(inventory.usage.recipes);
        self.checkouts = std::mem::take(&mut inventory.checkouts);
        let after = global
            .ram
            .empty_after()
            .map_err(|d| d.cause)?
            .map(fastgate_base::time::millis);
        for row in &mut self.checkouts {
            row.empty_in_ms = after
                .zip(row.idle_ms)
                .map(|(delay, idle)| delay.saturating_sub(idle));
        }
        let (retained, grant, source) = measurements(args, &inventory)
            .ok_or("provide a measured full-run kernel memory peak and retained target size, or use a recent verified cache observation")?;
        self.retained_per_checkout_bytes = Some(retained);
        self.active_grant_bytes = Some(grant);
        self.source = Some(source);
        let room = builds::memory_room(store.as_ref(), limits, &seen).map_err(|d| d.cause)?;
        let (total, room) = usable_memory(seen.memory_total, room)?;
        if proposal_limit(total) == 0 {
            return Err(format!(
                "fastgate recommends leaving the RAM cache off below 32 GB of usable memory. {YOURS}"
            ));
        }
        let reused = if source == "recent guarded runs" {
            inventory.usage.total.occupied_bytes
        } else {
            0
        };
        let (count, bytes) = propose(
            self.requested_checkouts,
            retained,
            grant,
            reused,
            &inventory,
            total,
            room,
        )
        .ok_or_else(|| format!(
            "the cache and one active writer exceed the {} recommendation or available tmpfs and RAM. {YOURS}",
            bytes(proposal_limit(total))
        ))?;
        self.proposed_checkouts = count;
        self.proposed_bytes = Some(bytes);
        self.config = Some(format!("ram:\n  budget: {}GiB", bytes / GIB));
        if count < self.requested_checkouts {
            self.add_note("the proposal covers fewer checkouts than requested".into());
        }
        Ok(())
    }

    fn record_budget(&mut self, budget: Budget) {
        if let Budget::Configured(value) = budget {
            self.configured_bytes = Some(value);
            self.budget_source = Some("~/.fastgate/fastgate.yaml");
        }
        self.effective_bytes = Some(budget.bytes());
        self.mode = if budget.bytes() == 0 {
            "disk"
        } else {
            "configured"
        };
    }

    pub(super) fn text(&self) -> String {
        let mut text = format!("RAM cache: {}\n", self.mode);
        if let Some((amount, source)) = self.effective_bytes.zip(self.budget_source) {
            let _ = writeln!(
                text,
                "  {} machine-wide RAM cache limit from {source}",
                bytes(amount)
            );
        }
        if let Some(unit) = self.shutdown_unit {
            let _ = writeln!(text, "  shutdown save through {unit}");
        }
        if let Some(used) = self.occupied_bytes {
            let _ = writeln!(text, "  {} occupied", bytes(used));
        }
        if let (Some(rust), Some(recipes)) = (self.rust, self.recipes) {
            for (name, part) in [("Rust", rust), ("recipes", recipes)] {
                let _ = writeln!(
                    text,
                    "  {name} {} occupied · {} growth reserved",
                    bytes(part.occupied_bytes),
                    bytes(part.reserved_growth_bytes)
                );
            }
        }
        for holder in &self.checkouts {
            use fastgate_base::format::duration;
            let activity = match (holder.idle_ms, holder.empty_in_ms) {
                (None, _) => "active".to_owned(),
                (Some(idle), None) => format!("idle {} · automatic emptying off", duration(idle)),
                (Some(idle), Some(0)) => format!("idle {} · due now", duration(idle)),
                (Some(idle), Some(left)) => {
                    format!("idle {} · empties in {}", duration(idle), duration(left))
                }
            };
            let _ = writeln!(
                text,
                "  {} retained · {} growth reserved · {activity} · {} · {}",
                bytes(holder.retained_bytes),
                bytes(holder.reserved_growth_bytes),
                holder.block.as_deref().unwrap_or("Rust"),
                holder.checkout.display()
            );
        }
        if let Some(config) = &self.config {
            text.push_str(&format!(
                "Proposed for {} checkout(s), allowing one active writer:\n{config}\n",
                self.proposed_checkouts
            ));
        }
        if let Some(why) = &self.note {
            text.push_str(why);
            text.push('\n');
        }
        text
    }
}

fn measurements(args: &ArgMatches, inventory: &Inventory) -> Option<(u64, u64, &'static str)> {
    if let (Some(retained), Some(peak)) = (
        args.get_one::<u64>("ram-retained-mib"),
        args.get_one::<u64>("ram-peak-mib"),
    ) {
        let retained = retained.checked_mul(MIB)?;
        let peak = peak.checked_mul(MIB)?;
        // Round up with the queue's usual headroom and keep the minimum grant available.
        return Some((retained, growth(peak)?, "supplied full-run measurement"));
    }
    Some((
        inventory.recent_retained_bytes?,
        growth(inventory.recent_peak_bytes?)?,
        "recent guarded runs",
    ))
}

fn growth(peak: u64) -> Option<u64> {
    Some(peak.checked_add(peak.div_ceil(4))?.max(FIRST_GRANT))
}

fn usable_memory(mut total: u64, mut room: u64) -> Result<(u64, u64), String> {
    for path in machine::cgroup::own().map_err(|d| d.cause)?.ancestors() {
        if let Some(limit) = machine::cgroup::memory(path).map_err(|d| d.cause)? {
            total = total.min(limit.max);
            room = room.min(limit.room());
        }
    }
    Ok((total, room))
}

/// What every recommendation leaves to the person.
const YOURS: &str = "It is only advice: a `ram.budget` that you set in `~/.fastgate/fastgate.yaml`, \
such as `2GiB`, counts at any size";

/// The most recommended for Rust builds in RAM: a quarter of the machine's memory, and nothing
/// below 32 GB. Explicit settings still win.
pub(in crate::commands) fn proposal_limit(total: u64) -> u64 {
    if total < 32_000_000_000 { 0 } else { total / 4 }
}

/// The budget to start with where nothing is measured yet. `None`: the computer is too small.
fn first_gib(total: u64) -> Option<u64> {
    let limit = proposal_limit(total);
    (limit > 0).then(|| (limit / GIB).max(SMALLEST_GIB))
}

/// What this computer's config says of Rust builds in RAM, for the advice about them. `None`: its
/// owner turned them off, the computer offers them no room, or one of both could not be read.
pub(super) fn now() -> Option<RamBudget> {
    if builds::NOT_OFFERED.is_some() {
        return None;
    }
    let home = fastgate_store::locate().ok()?;
    let ram = fastgate_workspace::config::load_global(&home.path)
        .ok()?
        .global
        .ram;
    let memory = fastgate_queue::machine_memory;
    of_budget(
        crate::commands::queue::ram_budget(&ram, memory).ok()?,
        || Some(usable_memory(memory().ok()?, u64::MAX).ok()?.0),
    )
}

fn of_budget(budget: Budget, usable: impl FnOnce() -> Option<u64>) -> Option<RamBudget> {
    match budget {
        Budget::Configured(0) => None,
        Budget::Configured(_) => Some(RamBudget::Set),
        Budget::Unconfigured => {
            let suits_gib = first_gib(usable()?)?;
            Some(RamBudget::Unset { suits_gib })
        }
    }
}

fn propose(
    requested: u32,
    retained: u64,
    grant: u64,
    reused: u64,
    inventory: &Inventory,
    total: u64,
    room: u64,
) -> Option<(u32, u64)> {
    // Current resident tmpfs pages already reduced MemAvailable. Only new bytes need room.
    let new_room = inventory.tmpfs_free_bytes.min(room).checked_sub(grant)?;
    let held_room = new_room
        .saturating_add(reused)
        .min(proposal_limit(total).checked_sub(grant)?);
    let limit = held_room.checked_div(retained).unwrap_or(u64::MAX);
    let count = u32::try_from(u64::from(requested).min(limit)).ok()?;
    let desired = retained * u64::from(count) + grant;
    (count > 0).then_some((count, desired.div_ceil(GIB) * GIB))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advise_only_when_the_budget_exceeds_the_whole_disk() {
        assert!(disk_advice(62 * GIB, 62 * GIB, "/dev/shm").is_none());
        assert!(
            disk_advice(90 * GIB, 62 * GIB, "/dev/shm")
                .unwrap()
                .contains("sudo mount -o remount,size=90G /dev/shm")
        );
    }

    #[test]
    fn live_room_and_measured_retention_limit_the_proposed_checkout_count() {
        let mut view = Inventory {
            usage: builds::Usage {
                total: builds::UsagePart {
                    occupied_bytes: GIB,
                    ..Default::default()
                },
                ..Default::default()
            },
            tmpfs_free_bytes: 10 * GIB,
            ..Inventory::default()
        };
        assert_eq!(
            propose(3, 2 * GIB, 4 * GIB, GIB, &view, 64 * GIB, 7 * GIB),
            Some((2, 8 * GIB))
        );
        view.tmpfs_free_bytes = 4 * GIB;
        assert_eq!(
            propose(2, 2 * GIB, 4 * GIB, GIB, &view, 64 * GIB, 16 * GIB),
            None
        );
        view.tmpfs_free_bytes = 100 * GIB;
        assert_eq!(
            propose(u32::MAX, GIB, GIB, 0, &view, 128 * GIB, 101 * GIB),
            Some((31, 32 * GIB))
        );
    }

    #[test]
    fn the_first_budget_is_offered_only_where_nobody_chose_and_the_memory_is_enough() {
        let of = |budget, total| of_budget(budget, || Some(total));
        let offered = |gib| Some(RamBudget::Unset { suits_gib: gib });
        assert_eq!(of(Budget::Unconfigured, 31_999_999_999), None);
        assert_eq!(of(Budget::Unconfigured, 32_000_000_000), offered(8));
        assert_eq!(of(Budget::Unconfigured, 123 * GIB), offered(30));
        assert_eq!(of_budget(Budget::Unconfigured, || None), None);
        // `0GiB` is a choice, and a budget is one on every computer.
        assert_eq!(of(Budget::Configured(0), 123 * GIB), None);
        assert_eq!(of(Budget::Configured(GIB), 8 * GIB), Some(RamBudget::Set));
    }

    #[test]
    fn retained_data_still_counts_toward_the_machine_limit() {
        let view = Inventory {
            tmpfs_free_bytes: 4 * GIB,
            ..Inventory::default()
        };
        let offer = |gib: u64| propose(50, GIB, 4 * GIB, 40 * GIB, &view, gib * GIB, 4 * GIB);
        assert_eq!(offer(8), None);
        assert_eq!(offer(16), None);
        assert_eq!(offer(32), Some((4, 8 * GIB)));
        assert_eq!(offer(64), Some((12, 16 * GIB)));
        assert_eq!(offer(123), Some((26, 30 * GIB)));
        assert_eq!(offer(369), Some((40, 44 * GIB)));
    }
}
