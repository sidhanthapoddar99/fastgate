//! Checks the single-pass activity reader against both a full in-memory fold of every kept
//! command and the old grouped/four-scan SQL queries, across projects, worktrees, failures,
//! narrowed runs, tight bucket bounds, and queued rows.

use super::{
    DAY, HOUR, MINUTE, NOW, agent, command, keep, measured, midnight, reader, reused, store,
    unmeasured,
};
use crate::Store;
use crate::commands::Command;
use crate::store::{MIGRATIONS, OVERLAP_SCHEMA};
use fastgate_base::starter::Starter;
use std::path::Path;
use std::time::Duration;

fn older(dir: &Path) -> Store {
    let steps = &MIGRATIONS[..usize::try_from(OVERLAP_SCHEMA).expect("small")];
    Store::open_at(&dir.join("store.sqlite"), steps).expect("the older build")
}

#[test]
fn single_pass_activity_matches_full_fold_and_reference_sql_across_bounds_and_ranges() {
    let first = midnight() - 44 * DAY + 6 * HOUR;
    let commands: Vec<Command> = (0..180_i64)
        .map(|n| {
            let mut c = command(&format!("m{n:03}"), first + n * (5 * HOUR + 47 * MINUTE));
            c.project = ["alpha", "beta", "gamma"][usize::try_from(n % 3).unwrap()].into();
            c.worktree = format!("/w/{}/slot-{}", c.project, n % 2);
            c.started_by = match n % 5 {
                0 => Starter::Person,
                1 => Starter::Script,
                2 => agent(&format!("s{}", n / 12)),
                _ => Starter::Agent {
                    name: "Codex".into(),
                    session: Some(format!("x{}", n / 18)),
                },
            };
            c.exit = [0, 1, 0, 2, 0, 130, 0, 1][usize::try_from(n % 8).unwrap()];
            c.filter = (n % 4 == 1).then(|| "--filter unit".into());
            c.commit = Some(format!("c{}", n / 7));
            c.args = match n % 5 {
                0 => None,
                1 => Some(vec!["--all".into()]),
                2 => Some(vec!["--no-cache".into()]),
                _ => Some(Vec::new()),
            };
            c.whole = Duration::from_millis(u64::try_from(1_500 + (n * 503) % 20_000).unwrap());
            c.targets.push(measured("t1"));
            if n % 3 == 0 {
                c.targets.push(unmeasured("t2"));
            }
            if n % 5 == 2 {
                c.reused = reused(&["t1"]);
            }
            c
        })
        .collect();

    // Reference: store written before summaries, so `activity` folds every command in memory.
    let ref_dir = tempfile::tempdir().expect("temp");
    let mut old = older(ref_dir.path());
    for c in &commands {
        keep(&mut old, c);
    }
    drop(old);

    // Stored summaries: all commands written through the current writer.
    let stored_dir = tempfile::tempdir().expect("temp");
    let mut ours = store(stored_dir.path());
    for c in &commands {
        keep(&mut ours, c);
    }

    // Mixed: most commands in summaries, newest 15 waiting in command_unsummed.
    let mixed_dir = tempfile::tempdir().expect("temp");
    let (head, tail) = commands.split_at(commands.len() - 15);
    let mut mixed_ours = store(mixed_dir.path());
    for c in head {
        keep(&mut mixed_ours, c);
    }
    drop(mixed_ours);
    let mut mixed_old = older(mixed_dir.path());
    for c in tail {
        keep(&mut mixed_old, c);
    }
    drop(mixed_old);

    for kept in [7, 30, 90] {
        for most in [2, 8, 25, crate::commands::MOST_BUCKETS] {
            let read_at = |dir: &Path| {
                let r = reader(dir);
                crate::commands::read::activity::read_all(
                    r.connection(),
                    (r.schema().written, NOW, kept),
                    most,
                )
                .expect("activity")
            };
            let want = read_at(ref_dir.path());
            let got_stored = read_at(stored_dir.path());
            let got_mixed = read_at(mixed_dir.path());
            assert_eq!(got_stored, want, "stored kept={kept} most={most}");
            assert_eq!(got_mixed, want, "mixed kept={kept} most={most}");
        }
    }

    // Also verify starter counts and distinct sessions against direct per-range SQL queries.
    let r = reader(stored_dir.path());
    let got = crate::commands::read::activity::read_all(
        r.connection(),
        (r.schema().written, NOW, 90),
        crate::commands::MOST_BUCKETS,
    )
    .expect("activity");
    type StarterRow = (String, [u64; 7]);
    let today = &got.today.day;
    for days in [1_u32, 7, 30, 90] {
        let back = format!("-{} days", days - 1);
        let mut stmt = r
            .connection()
            .prepare(
                "SELECT starter, sum(runs), sum(failed), sum(in_session), sum(everything),
                   sum(no_cache), sum(args_unknown), sum(same_again)
                 FROM hour_sum WHERE day BETWEEN date(?1, ?2) AND ?1 GROUP BY starter",
            )
            .expect("counts");
        let rows: Vec<StarterRow> = stmt
            .query_map(rusqlite::params![today, &back], |row| {
                Ok((
                    row.get(0)?,
                    [
                        row.get::<_, i64>(1)? as u64,
                        row.get::<_, i64>(2)? as u64,
                        row.get::<_, i64>(3)? as u64,
                        row.get::<_, i64>(4)? as u64,
                        row.get::<_, i64>(5)? as u64,
                        row.get::<_, i64>(6)? as u64,
                        row.get::<_, i64>(7)? as u64,
                    ],
                ))
            })
            .expect("q")
            .collect::<Result<_, _>>()
            .expect("rows");
        for (starter, nums) in rows {
            let found = got
                .starters
                .iter()
                .find(|s| s.days == days && s.starter == starter && s.narrowed)
                .expect("starter");
            assert_eq!(
                [
                    found.runs,
                    found.failed,
                    found.runs_in_sessions,
                    found.everything,
                    found.no_cache,
                    found.args_unknown,
                    found.same_again,
                ],
                nums,
                "days={days} starter={starter}"
            );
            let sessions: u64 = r
                .connection()
                .query_row(
                    "SELECT count(DISTINCT session) FROM session_day
                     WHERE day BETWEEN date(?1, ?2) AND ?1 AND starter = ?3",
                    rusqlite::params![today, &back, &starter],
                    |row| Ok(row.get::<_, i64>(0)? as u64),
                )
                .expect("sessions");
            assert_eq!(
                found.sessions,
                (nums[2] > 0).then_some(sessions),
                "sessions days={days} starter={starter}"
            );
        }
    }
}
