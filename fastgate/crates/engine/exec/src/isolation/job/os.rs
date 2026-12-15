//! The calls that make, read and end a Job Object. Every one goes through firehazard's safe
//! wrappers, so this module holds no unsafe code.

use super::limits::{self, ReadBack};
use super::query::{JobQuery, Opened};
use fastgate_base::process::{Alive, Birth, Identity};
use fastgate_base::sync::lock;
use firehazard::job::object::{
    BasicAccountingInformation, BasicProcessIdList, CpuRateControlInformation,
    ExtendedLimitInformation, LimitViolationInformation, limit,
};
use firehazard::{access, job, process, token};
use std::io;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

/// The violation flag a Job sets once its commit cap was reached.
const MEMORY_VIOLATION: u32 = 0x0000_0200;

/// The exit code every process of a Job gets when fastgate ends it.
pub(crate) const ENDED: u32 = 1;

/// A firehazard error as the OS error it carries.
pub(crate) fn os_error(error: firehazard::Error) -> io::Error {
    io::Error::from(error)
}

/// A Job this process holds a handle to. The handle sits behind a lock, so one Job can be read
/// from the threads of a run.
#[derive(Debug)]
pub(crate) struct Job {
    handle: Mutex<job::OwnedHandle>,
}

/// The limits a Job is made with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Asked {
    pub(crate) memory: Option<u64>,
    pub(crate) weight: Option<u16>,
}

impl Job {
    /// Makes a Job, named so another process can find it or unnamed, that ends its processes when
    /// its last handle closes, with `asked`'s limits, and reads them back. A commit cap the OS
    /// does not take is an error; a CPU rate it refuses is reported in the read-back.
    pub(crate) fn create(name: Option<&str>, asked: Asked) -> io::Result<(Self, ReadBack)> {
        let handle = job::create_job_object_w(None, name).map_err(os_error)?;
        let job = Self {
            handle: Mutex::new(handle),
        };
        let mut limits = ExtendedLimitInformation::default();
        limits.basic_limit_information.limit_flags = limit::KILL_ON_JOB_CLOSE;
        if let Some(memory) = asked.memory {
            limits.job_memory_limit = usize::try_from(memory)
                .ok()
                .filter(|bytes| *bytes > 0)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "no valid Job commit limit")
                })?;
            limits.basic_limit_information.limit_flags |= limit::JOB_MEMORY;
        }
        job::set_information_job_object(&job.handle(), limits).map_err(os_error)?;
        let cpu_refused = asked.weight.and_then(|weight| {
            let rate = CpuRateControlInformation::from_weight(u32::from(weight), false, false);
            job::set_information_job_object(&job.handle(), rate)
                .err()
                .map(|e| limits::cpu_refusal(code(&e), &format!("{e:?}")))
        });
        let read = job.read_back(cpu_refused);
        Ok((job, read))
    }

    /// Opens the Job named `name` to read it and to assign processes to it.
    pub(crate) fn open(name: &str) -> Result<Self, firehazard::Error> {
        let handle =
            job::open_job_object_w(access::GENERIC_READ | access::GENERIC_WRITE, false, name)?;
        Ok(Self {
            handle: Mutex::new(handle),
        })
    }

    pub(crate) fn handle(&self) -> MutexGuard<'_, job::OwnedHandle> {
        lock(&self.handle)
    }

    /// The limits the Job reports now.
    pub(crate) fn read_back(&self, cpu_refused: Option<String>) -> ReadBack {
        let memory = job::query_information_job_object::<ExtendedLimitInformation>(&self.handle())
            .map(|info| {
                (info.basic_limit_information.limit_flags & limit::JOB_MEMORY != Default::default())
                    .then(|| u64::try_from(info.job_memory_limit).unwrap_or(u64::MAX))
            })
            .map_err(|e| format!("{e:?}"));
        let weight = job::query_information_job_object::<CpuRateControlInformation>(&self.handle())
            .map(|info| info.weight().map(|w| u16::try_from(w).unwrap_or(u16::MAX)))
            .map_err(|e| format!("{e:?}"));
        ReadBack {
            memory,
            weight,
            cpu_refused,
        }
    }

    pub(crate) fn accounting(&self) -> io::Result<BasicAccountingInformation> {
        job::query_information_job_object::<BasicAccountingInformation>(&self.handle())
            .map_err(os_error)
    }

    /// How many processes the Job holds now.
    pub(crate) fn active(&self) -> io::Result<u32> {
        Ok(self.accounting()?.active_processes)
    }

    /// The IDs of the Job's processes now, its nested Jobs' included.
    pub(crate) fn members(&self) -> io::Result<Vec<u32>> {
        let list = job::query_information_job_object::<BasicProcessIdList>(&self.handle())
            .map_err(os_error)?;
        Ok(list
            .process_id_list
            .iter()
            .filter_map(|pid| u32::try_from(*pid).ok())
            .collect())
    }

    /// Whether `who` is one of the Job's processes: its ID is in the Job's list and it still has
    /// the birth it was named by.
    /// This process is asked of the kernel directly, because the pinned binding reads the Job's
    /// process list into a buffer it does not grow, and fails once the Job holds a few processes.
    pub(crate) fn contains(&self, who: &Identity) -> io::Result<bool> {
        if Identity::this().is_ok_and(|me| me == *who) {
            return self.holds_self();
        }
        if !self.members()?.contains(&who.pid) {
            return Ok(false);
        }
        match who.alive() {
            Alive::Yes => Ok(true),
            Alive::No => Ok(false),
            Alive::Unknown(why) => Err(io::Error::other(why)),
        }
    }

    /// The CPU time all the Job's processes used, the ended ones included.
    pub(crate) fn cpu(&self) -> io::Result<Duration> {
        let info = self.accounting()?;
        let ticks = info.total_user_time.saturating_add(info.total_kernel_time);
        Ok(Duration::from_nanos(ticks.saturating_mul(100)))
    }

    /// Opens the run Job named `name` only to read it.
    pub(crate) fn open_to_read(name: &str) -> io::Result<Self> {
        let handle = job::open_job_object_w(access::GENERIC_READ, false, name).map_err(os_error)?;
        Ok(Self {
            handle: Mutex::new(handle),
        })
    }

    /// The Job's commit limit, `None` when it has none, and the most commit its processes held
    /// at once, from one reading.
    pub(crate) fn commit(&self) -> io::Result<(Option<u64>, u64)> {
        let info = job::query_information_job_object::<ExtendedLimitInformation>(&self.handle())
            .map_err(os_error)?;
        let capped =
            info.basic_limit_information.limit_flags & limit::JOB_MEMORY != Default::default();
        let limit = capped.then(|| u64::try_from(info.job_memory_limit).unwrap_or(u64::MAX));
        Ok((
            limit,
            u64::try_from(info.peak_job_memory_used).unwrap_or(u64::MAX),
        ))
    }

    /// The most commit the Job's processes held at once.
    pub(crate) fn peak_commit(&self) -> io::Result<u64> {
        let info = job::query_information_job_object::<ExtendedLimitInformation>(&self.handle())
            .map_err(os_error)?;
        Ok(u64::try_from(info.peak_job_memory_used).unwrap_or(u64::MAX))
    }

    /// `Some(limit)` once the Job's commit cap was reached, else `None`.
    pub(crate) fn reached(&self) -> io::Result<Option<u64>> {
        let info = job::query_information_job_object::<LimitViolationInformation>(&self.handle())
            .map_err(os_error)?;
        Ok((info.violation_limit_flags & MEMORY_VIOLATION != 0).then_some(info.job_memory_limit))
    }

    /// Ends every process of the Job and of the Jobs nested in it.
    pub(crate) fn terminate(&self) -> io::Result<()> {
        job::terminate_job_object(&self.handle(), ENDED).map_err(os_error)
    }

    /// Puts this process in the Job.
    pub(crate) fn assign_self(&self) -> io::Result<()> {
        job::assign_process_to_job_object(&self.handle(), process::get_current_process())
            .map_err(os_error)
    }

    /// Whether this process is in the Job.
    pub(crate) fn holds_self(&self) -> io::Result<bool> {
        job::is_process_in_job(process::get_current_process(), Some(&self.handle()))
            .map_err(os_error)
    }
}

/// The OS error number inside a firehazard error.
pub(crate) fn code(error: &firehazard::Error) -> u32 {
    u32::from(*error)
}

/// The session this process runs in.
pub(crate) fn session() -> Result<u32, String> {
    token::open_process_token(process::get_current_process(), token::QUERY)
        .and_then(|token| token.session_id())
        .map_err(|e| format!("{e:?}"))
}

/// The calls a process with only a Job's record makes.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct OsQuery;

impl JobQuery for OsQuery {
    fn session(&self) -> Result<u32, String> {
        session()
    }

    fn launcher(&self, who: &Identity) -> Alive {
        if !matches!(who.birth, Birth::Windows { .. }) {
            return Alive::Unknown(format!(
                "process {} was not named by a Windows birth",
                who.pid
            ));
        }
        who.alive()
    }

    fn open(&self, name: &str) -> Result<Opened, String> {
        let job = match job::open_job_object_w(access::GENERIC_READ, false, name) {
            Ok(handle) => Job {
                handle: Mutex::new(handle),
            },
            Err(e) => return Ok(Opened::Unopenable(format!("{e:?}"))),
        };
        job.active().map(Opened::Active).map_err(|e| e.to_string())
    }
}

/// What this host's Jobs hold, from a test Job made once with a commit cap and a CPU rate weight.
pub(crate) fn probe() -> crate::capabilities::Declared {
    const TEST_MEMORY: u64 = 64 << 20;
    let weight = limits::weight(crate::isolation::types::CpuClass::Edit);
    let asked = Asked {
        memory: Some(TEST_MEMORY),
        weight: Some(weight),
    };
    let read = match Job::create(None, asked) {
        Ok((_, read)) => read,
        Err(e) => ReadBack {
            memory: Err(e.to_string()),
            weight: Err(e.to_string()),
            cpu_refused: None,
        },
    };
    limits::declared(&read, TEST_MEMORY, weight)
}
