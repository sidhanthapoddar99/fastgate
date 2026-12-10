//! Whether a run Job still holds work, read by a process that has only its record: the Job's name,
//! its launcher and the session it was made in.
//!
//! The launcher holds the Job's only handle, so while it runs the Job is there. Once it is dead,
//! a Job that still opens by name answers with its process count. A name that no longer opens
//! means the last handle closed and the kernel is ending the processes, which takes time, so it
//! reads as retiring until one grace has passed since the death was first seen. A prober in another
//! session cannot open a `Local\` name at all, so it waits out the same grace. This bounded wait is
//! the one place this backend frees room on time rather than on a count.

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

/// When this process first saw each dead launcher, by its Job's name. Counting from this
/// process's first sight, not from the death itself, only ever waits longer.
#[derive(Debug, Default)]
pub struct Deaths(Mutex<HashMap<String, Instant>>);

impl Deaths {
    fn seen(&self) -> MutexGuard<'_, HashMap<String, Instant>> {
        self.0.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    /// When the death behind `name` was first seen, noting `now` if it is new.
    fn first_seen(&self, name: &str, now: Instant) -> Instant {
        *self.seen().entry(name.to_owned()).or_insert(now)
    }

    /// Forgets `name`, once its Job is shown absent, so the table never grows past the live Jobs.
    fn forget(&self, name: &str) {
        self.seen().remove(name);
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
    let here = match query.session() {
        Ok(session) => session,
        Err(why) => return Presence::Unknown(format!("this process's session: {why}")),
    };
    if here == job.session {
        match query.open(job.name) {
            Ok(Opened::Active(0)) => {
                deaths.forget(job.name);
                return Presence::Absent;
            }
            Ok(Opened::Active(_)) => return Presence::Retiring,
            Ok(Opened::Unopenable(_)) => {}
            Err(why) => return Presence::Unknown(format!("Job {}: {why}", job.name)),
        }
    }
    let since = now.saturating_duration_since(deaths.first_seen(job.name, now));
    if since < GRACE {
        return Presence::Retiring;
    }
    deaths.forget(job.name);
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
    fn an_absent_job_is_forgotten_so_a_reused_name_waits_again() {
        let deaths = Deaths::default();
        let query = table(1, Alive::No, gone());
        let first = Instant::now();
        read(&query, &deaths, first);
        assert_eq!(read(&query, &deaths, first + GRACE), Presence::Absent);
        let later = first + GRACE * 3;
        assert_eq!(read(&query, &deaths, later), Presence::Retiring);
    }
}
