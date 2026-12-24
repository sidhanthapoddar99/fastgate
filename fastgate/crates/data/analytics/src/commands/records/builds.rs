//! The builds that served more than one target of a command. Another target than its maker says
//! that it used one, and says all of it, so that nothing is lost with the maker's own report.

use crate::commands::read::{duration, lines};
use crate::store::BUILDS_SCHEMA;
use crate::timings::nanos;
use rusqlite::{Connection, Row, Transaction, params};
use std::time::Duration;

/// That a target took its tests from a build that another target of the command made.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildUse {
    pub target: String,
    /// The target in whose time it was made.
    pub maker: String,
    /// `passed` or `failed`. A target of a failed build may have made its own afterwards.
    pub status: String,
    /// What it built, by name. None when the whole project was built.
    pub packages: Vec<String>,
    /// From the command's start.
    pub start: Duration,
    pub wall: Duration,
    /// The processor time it used. `None` where nothing counted it.
    pub cpu: Option<Duration>,
    /// How long the target waited for it.
    pub waited: Duration,
}

/// One such build, and who used it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SharedBuild {
    pub maker: String,
    pub status: String,
    pub packages: Vec<String>,
    pub start: Duration,
    pub wall: Duration,
    pub cpu: Option<Duration>,
    /// The targets but its maker, and how long each waited for it, by name.
    pub users: Vec<(String, Duration)>,
}

/// The builds of `uses`, in the order they started.
pub fn shared_builds(uses: &[BuildUse]) -> Vec<SharedBuild> {
    let mut found: Vec<SharedBuild> = Vec::new();
    for used in uses {
        let is_it =
            |build: &&mut SharedBuild| (&build.maker, build.start) == (&used.maker, used.start);
        let user = (used.target.clone(), used.waited);
        match found.iter_mut().find(is_it) {
            Some(build) => build.users.push(user),
            None => found.push(SharedBuild {
                maker: used.maker.clone(),
                status: used.status.clone(),
                packages: used.packages.clone(),
                start: used.start,
                wall: used.wall,
                cpu: used.cpu,
                users: vec![user],
            }),
        }
    }
    found.sort_by(|a, b| (a.start, &a.maker).cmp(&(b.start, &b.maker)));
    found.iter_mut().for_each(|build| build.users.sort());
    found
}

/// Adds `uses` to the command `id`, which is written already. `None`: it did not look, so nothing is
/// written.
pub(super) fn insert(
    tx: &Transaction<'_>,
    id: &str,
    uses: Option<&[BuildUse]>,
    known: u32,
) -> rusqlite::Result<()> {
    let Some(uses) = uses.filter(|_| known >= BUILDS_SCHEMA) else {
        return Ok(());
    };
    tx.prepare_cached("UPDATE command_run SET shared_builds = ?2 WHERE id = ?1")?
        .execute(params![id, shared_builds(uses).len()])?;
    for used in uses {
        tx.prepare_cached(
            "INSERT OR REPLACE INTO command_build
               (command_id, target, maker, start_ns, wall_ns, cpu_ns, status, packages, waited_ns)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?
        .execute(params![
            id,
            used.target,
            used.maker,
            nanos(used.start),
            nanos(used.wall),
            used.cpu.map(nanos),
            used.status,
            super::listed(&used.packages),
            nanos(used.waited),
        ])?;
    }
    Ok(())
}

/// What the columns of a `command_build` say, from the one at `at` on.
pub(super) const COLUMNS: &str =
    "target, maker, start_ns, wall_ns, cpu_ns, status, packages, waited_ns";

pub(super) fn used(row: &Row<'_>, at: usize) -> rusqlite::Result<BuildUse> {
    let packages: String = row.get(at + 6)?;
    let time = |column| duration(row, column).map(Option::unwrap_or_default);
    Ok(BuildUse {
        target: row.get(at)?,
        maker: row.get(at + 1)?,
        start: time(at + 2)?,
        wall: time(at + 3)?,
        cpu: duration(row, at + 4)?,
        status: row.get(at + 5)?,
        packages: lines(Some(&packages)),
        waited: time(at + 7)?,
    })
}

/// Those of the command `id`, in a store at schema `written`. `None`: it did not say.
pub(super) fn of_command(
    conn: &Connection,
    written: u32,
    id: &str,
) -> rusqlite::Result<Option<Vec<BuildUse>>> {
    if written < BUILDS_SCHEMA {
        return Ok(None);
    }
    let known: Option<u32> = conn.query_row(
        "SELECT shared_builds FROM command_run WHERE id = ?1",
        [id],
        |row| row.get(0),
    )?;
    if known.is_none() {
        return Ok(None);
    }
    let mut statement = conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM command_build WHERE command_id = ?1 ORDER BY start_ns, maker, target"
    ))?;
    let uses = statement.query_map([id], |row| used(row, 0))?;
    uses.collect::<rusqlite::Result<_>>().map(Some)
}
