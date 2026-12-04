//! Select the fixed inputs to a merge without including files from other size tiers.

use super::MergeCut;
use super::{GROUP, MEDIUM, Maintenance, SMALL};
use crate::Store;
use crate::disk::layout::is_segment_name;
use std::io;

#[derive(Clone)]
pub(super) struct Input {
    pub(super) name: String,
    pub(super) bytes: u64,
}

pub(super) fn list(store: &Store, mode: Maintenance) -> io::Result<Vec<Input>> {
    let folder = &store.live.segments;
    let cut = MergeCut::read(store)?;
    let installed = match &cut {
        Some(cut) => cut.installed(folder)?,
        None => false,
    };
    let mut segments = Vec::new();
    for name in folder.names_checked(|| mode.checkpoint())? {
        mode.checkpoint()?;
        if is_segment_name(&name)
            && (!installed || !cut.as_ref().is_some_and(|cut| cut.retires(&name)))
            && let Some(bytes) = folder.file_size(&name)?
        {
            segments.push(Input { name, bytes });
        }
    }
    segments.sort_unstable_by(|a, b| a.name.cmp(&b.name));
    Ok(segments)
}

pub(super) fn bytes(group: &[Input]) -> u64 {
    group
        .iter()
        .fold(0, |sum, segment| sum.saturating_add(segment.bytes))
}

pub(super) fn select(segments: &[Input], mode: Maintenance) -> Option<Vec<Input>> {
    same_tier(segments, mode, GROUP, |size| size < SMALL).or_else(|| {
        let width = match mode {
            Maintenance::Automatic(_) => return None,
            Maintenance::SegmentPressure(_) => 2,
            _ => GROUP,
        };
        same_tier(segments, mode, width, |size| {
            (SMALL..MEDIUM).contains(&size)
        })
    })
}

fn same_tier(
    segments: &[Input],
    mode: Maintenance,
    width: usize,
    fits: impl Fn(u64) -> bool,
) -> Option<Vec<Input>> {
    let mut candidates: Vec<_> = segments
        .iter()
        .filter(|segment| fits(segment.bytes))
        .collect();
    if candidates.len() < width {
        return None;
    }
    if mode.deadline().is_some() {
        candidates.sort_unstable_by_key(|segment| (segment.bytes, &segment.name));
    }
    candidates.truncate(width);
    candidates.sort_unstable_by_key(|segment| &segment.name);
    Some(candidates.into_iter().cloned().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tier_merge_excludes_interleaved_larger_segments() {
        let segments: Vec<_> = (0..9)
            .map(|i| Input {
                name: i.to_string(),
                bytes: if i == 4 { 250 << 20 } else { SMALL - 1 },
            })
            .collect();
        let chosen = select(&segments, Maintenance::Apply).unwrap();
        assert_eq!(chosen.len(), GROUP);
        assert!(chosen.iter().all(|entry| entry.bytes < SMALL));
    }

    #[test]
    fn automatic_chooses_smallest_eligible_group_without_a_four_mib_batch_cutoff() {
        let segments: Vec<_> = (0..10)
            .map(|i| Input {
                name: format!("{i:02}"),
                bytes: if i < 2 { SMALL - 1 } else { 1 << 20 },
            })
            .collect();
        let group = select(&segments, Maintenance::Automatic(std::time::Instant::now())).unwrap();
        assert_eq!(bytes(&group), 8 << 20);
    }
}
