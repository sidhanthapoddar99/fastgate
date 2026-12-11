//! Whether a run Job still holds work, read by a process that has only its record: the Job's name,
//! its launcher and the session it was made in.
//!
//! The launcher holds the Job's only handle, so while it runs the Job is there. Once it is dead,
//! a Job that still opens by name answers with its process count. A name that no longer opens
//! means the last handle closed and the kernel is ending the processes, which takes time, so it
//! reads as retiring until one grace has passed since the death was first seen. A prober in another
//! session cannot open a `Local\` name at all, so it waits out the same grace. This bounded wait is
//! the one place this backend frees room on time rather than on a count, and a launcher that left
//! its proof that it saw the Job empty spares every reader the wait.

use super::query::{JobQuery, Opened};
use crate::isolation::handle::Presence;
use fastgate_base::process::{Alive, Identity};
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long after a launcher's death was first seen a Job that cannot be opened still reads as
/// retiring. It is longer than the kernel takes to end a Job's processes after its last handle
/// closes, so room comes back only after they are gone.
pub const GRACE: Duration = Duration::from_secs(10);

/// How long a death stays noted. Far past the grace, so a Job shown absent keeps reading absent to
/// every reader in this process: several leases name one run Job, and a reader that saw it absent
/// must not see it retiring again on the next lease or on the recheck before its lease is set aside.
const KEEP: Duration = Duration::from_secs(3_600);

/// When this process first saw each dead launcher, by its Job's name. Counting from this
/// process's first sight, not from the death itself, only ever waits longer.
#[derive(Debug, Default)]
pub struct Deaths(Mutex<HashMap<String, (Identity, Instant)>>);

impl Deaths {
    fn seen(&self) -> MutexGuard<'_, HashMap<String, (Identity, Instant)>> {
        self.0.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    /// When the death of `launcher` behind `name` was first seen, noting `now` if it is new. A
    /// name noted with another launcher is a new Job and waits again. Deaths older than [`KEEP`]
    /// are dropped, so the table stays small.
    fn first_seen(&self, name: &str, launcher: &Identity, now: Instant) -> Instant {
        let mut seen = self.seen();
        seen.retain(|_, (_, at)| now.saturating_duration_since(*at) < KEEP);
        let entry = seen
            .entry(name.to_owned())
            .or_insert_with(|| (launcher.clone(), now));
        if entry.0 != *launcher {
            *entry = (launcher.clone(), now);
        }
        entry.1
    }
}

/// The table every presence read in this process shares.
pub fn deaths() -> &'static Deaths {
    static DEATHS: std::sync::OnceLock<Deaths> = std::sync::OnceLock::new();
    DEATHS.get_or_init(Deaths::default)
}

/// The run Job a record names.
#[derive(Debug, Clone, Copy)]
pub struct Recorded<'a> {
    pub name: &'a str,
    pub launcher: &'a Identity,
    pub session: u32,
    /// Whether that launcher left its proof that it saw the Job empty while it held the Job.
    pub emptied: bool,
}

/// Whether the recorded run Job still holds work, as read now through `query`.
pub fn presence(
    query: &impl JobQuery,
    job: Recorded<'_>,
    deaths: &Deaths,
    now: Instant,
) -> Presence {
    match query.launcher(job.launcher) {
        Alive::Yes => return Presence::Present,
        Alive::Unknown(why) => return Presence::Unknown(format!("its launcher: {why}")),
        Alive::No => {}
    }
    // Nothing can join a Job its launcher saw empty while holding its only handle.
    if job.emptied {
        return Presence::Absent;
    }
    let here = match query.session() {
        Ok(session) => session,
        Err(why) => return Presence::Unknown(format!("this process's session: {why}")),
    };
    if here == job.session {
        match query.open(job.name) {
            Ok(Opened::Active(0)) => return Presence::Absent,
            Ok(Opened::Active(_)) => return Presence::Retiring,
            Ok(Opened::Unopenable(_)) => {}
            Err(why) => return Presence::Unknown(format!("Job {}: {why}", job.name)),
        }
    }
    let since = now.saturating_duration_since(deaths.first_seen(job.name, job.launcher, now));
    if since < GRACE {
        return Presence::Retiring;
    }
    Presence::Absent
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_base::process::Birth;

    struct Table {
        session: Result<u32, String>,
        launcher: Alive,
        job: Result<Opened, String>,
        opened: std::cell::Cell<u32>,
    }

    impl JobQuery for Table {
        fn session(&self) -> Result<u32, String> {
            self.session.clone()
        }
        fn launcher(&self, _: &Identity) -> Alive {
            self.launcher.clone()
        }
        fn open(&self, _: &str) -> Result<Opened, String> {
            self.opened.set(self.opened.get() + 1);
            self.job.clone()
        }
    }

    fn table(session: u32, launcher: Alive, job: Opened) -> Table {
        Table {
            session: Ok(session),
            launcher,
            job: Ok(job),
            opened: Default::default(),
        }
    }

    fn launcher() -> Identity {
        Identity {
            pid: 4242,
            birth: Birth::Windows { creation: 7 },
        }
    }

    fn read(query: &Table, deaths: &Deaths, now: Instant) -> Presence {
        let launcher = launcher();
        let job = Recorded {
            name: "Local\\fastgate-run-0",
            launcher: &launcher,
            session: 1,
            emptied: false,
        };
        presence(query, job, deaths, now)
    }

    fn gone() -> Opened {
        Opened::Unopenable("the name is not found".into())
    }

    #[test]
    fn a_running_launcher_means_present_without_opening_the_job() {
        let query = table(1, Alive::Yes, Opened::Active(0));
        assert_eq!(
            read(&query, &Deaths::default(), Instant::now()),
            Presence::Present
        );
        assert_eq!(
            query.opened.get(),
            0,
            "opening it could keep a dead tree alive"
        );
    }

    #[test]
    fn a_launcher_that_cannot_be_read_is_unknown() {
        let query = table(1, Alive::Unknown("denied".into()), Opened::Active(0));
        let read = read(&query, &Deaths::default(), Instant::now());
        assert!(matches!(read, Presence::Unknown(why) if why.contains("denied")));
    }

    #[test]
    fn in_the_same_session_an_open_job_answers_by_its_count() {
        let deaths = Deaths::default();
        let now = Instant::now();
        let busy = table(1, Alive::No, Opened::Active(3));
        assert_eq!(read(&busy, &deaths, now), Presence::Retiring);
        let empty = table(1, Alive::No, Opened::Active(0));
        assert_eq!(read(&empty, &deaths, now), Presence::Absent);
    }

    #[test]
    fn a_job_that_opens_but_cannot_be_read_is_unknown() {
        let mut query = table(1, Alive::No, Opened::Active(0));
        query.job = Err("access denied".into());
        let read = read(&query, &Deaths::default(), Instant::now());
        assert!(matches!(read, Presence::Unknown(why) if why.contains("access denied")));
    }

    #[test]
    fn a_vanished_name_is_retiring_until_one_grace_after_the_death_was_seen() {
        let deaths = Deaths::default();
        let query = table(1, Alive::No, gone());
        let first = Instant::now();
        assert_eq!(read(&query, &deaths, first), Presence::Retiring);
        let almost = first + GRACE - Duration::from_millis(1);
        assert_eq!(read(&query, &deaths, almost), Presence::Retiring);
        assert_eq!(read(&query, &deaths, first + GRACE), Presence::Absent);
    }

    #[test]
    fn the_grace_counts_from_the_first_sight_not_the_latest() {
        let deaths = Deaths::default();
        let query = table(1, Alive::No, gone());
        let first = Instant::now();
        read(&query, &deaths, first);
        read(&query, &deaths, first + GRACE / 2);
        assert_eq!(read(&query, &deaths, first + GRACE), Presence::Absent);
    }

    #[test]
    fn another_session_never_opens_the_name_and_waits_out_the_grace() {
        let deaths = Deaths::default();
        let query = table(2, Alive::No, Opened::Active(0));
        let first = Instant::now();
        assert_eq!(read(&query, &deaths, first), Presence::Retiring);
        assert_eq!(
            query.opened.get(),
            0,
            "a Local name means another Job there"
        );
        assert_eq!(read(&query, &deaths, first + GRACE), Presence::Absent);
    }

    #[test]
    fn a_session_that_cannot_be_read_is_unknown() {
        let mut query = table(1, Alive::No, gone());
        query.session = Err("no token".into());
        let read = read(&query, &Deaths::default(), Instant::now());
        assert!(matches!(read, Presence::Unknown(why) if why.contains("no token")));
    }

    #[test]
    fn an_absent_job_stays_absent_to_every_later_read() {
        let deaths = Deaths::default();
        let query = table(1, Alive::No, gone());
        let first = Instant::now();
        read(&query, &deaths, first);
        assert_eq!(read(&query, &deaths, first + GRACE), Presence::Absent);
        assert_eq!(read(&query, &deaths, first + GRACE), Presence::Absent);
        assert_eq!(read(&query, &deaths, first + GRACE * 3), Presence::Absent);
    }

    #[test]
    fn a_name_behind_another_launcher_waits_again() {
        let deaths = Deaths::default();
        let query = table(1, Alive::No, gone());
        let first = Instant::now();
        read(&query, &deaths, first);
        assert_eq!(read(&query, &deaths, first + GRACE), Presence::Absent);
        let other = Identity {
            pid: 4243,
            birth: Birth::Windows { creation: 8 },
        };
        let job = Recorded {
            name: "Local\\fastgate-run-0",
            launcher: &other,
            session: 1,
            emptied: false,
        };
        assert_eq!(
            presence(&query, job, &deaths, first + GRACE * 2),
            Presence::Retiring
        );
    }

    #[test]
    fn a_death_older_than_the_keep_is_dropped() {
        let deaths = Deaths::default();
        let query = table(1, Alive::No, gone());
        let first = Instant::now();
        read(&query, &deaths, first);
        assert_eq!(read(&query, &deaths, first + KEEP), Presence::Retiring);
    }

    #[test]
    fn a_dead_launchers_proof_of_an_empty_job_frees_it_without_the_grace() {
        let launcher = launcher();
        for (session, job) in [(1, gone()), (2, Opened::Active(0))] {
            let query = table(session, Alive::No, job);
            let job = Recorded {
                name: "Local\\fastgate-run-0",
                launcher: &launcher,
                session: 1,
                emptied: true,
            };
            let read = presence(&query, job, &Deaths::default(), Instant::now());
            assert_eq!(read, Presence::Absent);
            assert_eq!(query.opened.get(), 0, "the proof needs no open");
        }
    }

    #[test]
    fn a_proof_never_frees_a_job_whose_launcher_still_runs() {
        let launcher = launcher();
        let query = table(1, Alive::Yes, gone());
        let job = Recorded {
            name: "Local\\fastgate-run-0",
            launcher: &launcher,
            session: 1,
            emptied: true,
        };
        let read = presence(&query, job, &Deaths::default(), Instant::now());
        assert_eq!(read, Presence::Present);
    }
}
