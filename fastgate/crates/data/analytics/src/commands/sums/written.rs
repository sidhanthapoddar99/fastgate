//! What each day's targets wrote to memory and what their reused passes saved, beside the sums of
//! [`super::targets`], and how many Cargo builds of a project had their files in RAM.

use super::{Added, TargetSum};
use rusqlite::{Row, Transaction, params};

/// A day, a project, and why its Cargo builds kept out of RAM. Empty for those that used it.
pub(crate) type BuildKey = (String, String, String);

/// The bytes whose number is known, and of how many runs or reused passes it is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Known {
    pub(crate) bytes: u64,
    pub(crate) of: u64,
}

impl Known {
    pub(crate) fn one(bytes: Option<i64>) -> Self {
        bytes.map_or_else(Self::default, |bytes| Self {
            bytes: u64::try_from(bytes).unwrap_or(0),
            of: 1,
        })
    }

    pub(crate) fn add(&mut self, other: Self) {
        self.bytes = self.bytes.saturating_add(other.bytes);
        self.of += other.of;
    }
}

/// What kept the Cargo build of one started target out of RAM, from its row's bytes written there,
/// its placement and the reason at column `at` on. `None` for a target that Cargo does not build,
/// and for one that an older fastgate ran.
pub(super) fn skipped(row: &Row<'_>, at: usize) -> rusqlite::Result<Option<String>> {
    let wrote: Option<i64> = row.get(at)?;
    let placement: Option<String> = row.get(at + 1)?;
    let in_ram = wrote.is_some() && placement.as_deref() == Some("ram");
    let skipped: Option<String> = row.get(at + 2)?;
    Ok(skipped.or_else(|| in_ram.then(String::new)))
}

pub(super) fn write(tx: &Transaction<'_>, added: &Added) -> rusqlite::Result<()> {
    let int = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
    for ((day, project, kind, target, worktree, narrowed), t) in &added.targets {
        let TargetSum { ram, kept_off, .. } = t;
        if ram.of + kept_off.of == 0 {
            continue;
        }
        tx.prepare_cached(
            "UPDATE target_day SET ram_bytes = ram_bytes + ?7, ram_known = ram_known + ?8,
               saved_bytes = saved_bytes + ?9, saved_bytes_known = saved_bytes_known + ?10
             WHERE day = ?1 AND project = ?2 AND kind = ?3 AND target = ?4 AND worktree = ?5
               AND narrowed = ?6",
        )?
        .execute(params![
            day,
            project,
            kind,
            target,
            worktree,
            narrowed,
            int(ram.bytes),
            int(ram.of),
            int(kept_off.bytes),
            int(kept_off.of),
        ])?;
    }
    for ((day, project, skipped), builds) in &added.builds {
        tx.prepare_cached(
            "INSERT INTO build_day (day, project, skipped, builds) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (day, project, skipped) DO UPDATE SET builds = builds + excluded.builds",
        )?
        .execute(params![day, project, skipped, int(*builds)])?;
    }
    Ok(())
}
