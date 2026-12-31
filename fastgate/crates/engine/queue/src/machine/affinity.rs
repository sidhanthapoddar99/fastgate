//! A process can be moved between sets while it waits. Read the masks for
//! this plan only, and keep a peer's full charge if it cannot be inspected.

use crate::store::Scan;
use fastgate_schedule::model::Machine;

#[cfg(target_os = "linux")]
fn mask(pid: u32) -> Option<Vec<u32>> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    parse(&status)
}

#[cfg(not(target_os = "linux"))]
fn mask(_: u32) -> Option<Vec<u32>> {
    None
}

#[cfg(any(test, target_os = "linux"))]
fn parse(status: &str) -> Option<Vec<u32>> {
    let list = status
        .lines()
        .find_map(|line| line.strip_prefix("Cpus_allowed_list:"))?;
    parse_list(list)
}

pub(super) fn parse_list(list: &str) -> Option<Vec<u32>> {
    let mut ids = Vec::new();
    for part in list.trim().split(',') {
        let (start, end) = part.split_once('-').unwrap_or((part, part));
        ids.extend(start.parse::<u32>().ok()?..=end.parse::<u32>().ok()?);
    }
    (!ids.is_empty()).then_some(ids)
}

pub(crate) fn own() -> Vec<u32> {
    mask(std::process::id()).unwrap_or_default()
}

/// The cores in another process's current mask, without guessing at its CPU quota.
pub(super) fn mask_threads(pid: u32) -> Option<u32> {
    u32::try_from(mask(pid)?.len()).ok()
}

fn overlap(own: &[u32], peer: &[u32]) -> (u32, u32) {
    let common = peer
        .iter()
        .filter(|cpu| own.binary_search(cpu).is_ok())
        .count();
    (common as u32, peer.len() as u32)
}

pub(crate) fn restrict(machine: &mut Machine, scan: &mut Scan) -> Vec<u32> {
    let ids = own();
    if ids.is_empty() || ids.len() >= machine.threads as usize {
        return Vec::new();
    }
    machine.allowed = Some(ids.len() as u32);
    let leases = scan.leases.iter_mut().map(|live| &mut live.lease.ticket);
    for ticket in leases.chain(&mut scan.tickets) {
        let pid = ticket.who.pid;
        if pid != std::process::id() {
            ticket.overlap = mask(pid).map(|peer| overlap(&ids, &peer));
        }
    }
    ids
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowed_cores_can_be_sparse_or_partly_shared() {
        let ids = |list| parse(&format!("Name: proc\nCpus_allowed_list:\t{list}\n")).unwrap();
        let own = ids("48-63");
        assert_eq!(overlap(&own, &ids("0-47")), (0, 48));
        assert_eq!(overlap(&own, &ids("0-59")), (12, 60));
        assert_eq!(overlap(&own, &own), (16, 16));
        assert_eq!(overlap(&own, &ids("4,40-50,63")), (4, 13));
    }
}
