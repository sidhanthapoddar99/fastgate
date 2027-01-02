//! Direct commands that can use a different number of jobs after launch.
//! One build holds this invocation's turn, so it keeps its whole memory cap.

use crate::commands::run::WidthWatch;
use fastgate_base::fs::claimed::Claimed;
use fastgate_diag::Result;
use fastgate_lang_rust::{builds::turn, jobserver::exec};
use fastgate_queue::launch::{Interrupt, Role, StartWait};
use fastgate_queue::run_table::{Grant, Place, Sizes};
use fastgate_queue::{Finished, Lease};
use fastgate_schedule::Limits;
use fastgate_schedule::run_table::{Allowance, Grows};
use std::ffi::OsString;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicU32;

pub(super) fn follows(argv: &[OsString]) -> bool {
    exec::follows(argv)
}

/// The run table owns the pipe. No other work shares this command's memory,
/// so a job uses a thread and needs no second memory charge.
fn turn_for(root: &Path, allowance: Allowance, width: u32, most: u32) -> Option<Grant> {
    let run = Claimed::claim(&root.join("run")).ok()?;
    let turns = turn::open(
        Place {
            run: &run,
            memory: None,
        },
        allowance,
        width,
    )
    .ok()?;
    let sizes = Sizes {
        job: |_, _| 0,
        beside: 0,
    };
    let mut line = turns.line(("exec", 0), sizes).growing(Grows::Surely);
    line.ready(most, 0).ok()?
}

struct Live {
    argv: Vec<OsString>,
    watch: WidthWatch,
    allowance: Allowance,
    grant: Grant,
    _root: tempfile::TempDir,
}

fn prepare(lease: &Lease, limits: &Limits, argv: &[OsString]) -> Option<Live> {
    let ask = &lease.record().ticket.ask;
    if lease.is_inherited()
        || lease.is_explicit_share()
        || lease.is_child_allocation()
        || ask.threads_min == ask.threads_max
        || !follows(argv)
    {
        return None;
    }
    let watch = WidthWatch::open(lease, limits, false)?;
    let root = tempfile::Builder::new()
        .prefix("fastgate-jobs-")
        .tempdir()
        .ok()?;
    let allowance = Allowance {
        memory: lease.runner_memory(),
        most: None,
    };
    let grant = turn_for(root.path(), allowance, lease.threads(), ask.threads_max)?;
    let Some(argv) = grant.tokens().and_then(|pipe| exec::opening(argv, pipe)) else {
        let _ = grant.end();
        return None;
    };
    Some(Live {
        argv,
        watch,
        allowance,
        grant,
        _root: root,
    })
}

/// Only an independently admitted command with a live pipe can give threads back.
/// The grant stays charged until the supervised command and its children have ended.
pub(super) fn run(
    lease: &mut Lease,
    limits: &Limits,
    argv: &[OsString],
    memory_wait: StartWait,
    interrupt: &Interrupt,
    setup: impl FnOnce(&mut Command),
    started: &mut bool,
) -> Result<Option<Finished>> {
    let role = (Role::QueueExec, interrupt);
    let Some(Live {
        argv,
        watch,
        allowance,
        grant,
        _root,
    }) = prepare(lease, limits, argv)
    else {
        if !lease.is_inherited() {
            lease.note_exec_width(false)?;
        }
        return lease.run_to_end(argv, memory_wait, role, setup, |_| {
            *started = true;
            |_: &Path| {}
        });
    };
    if let Err(why) = lease.note_exec_width(true) {
        let _ = grant.end();
        return Err(why);
    }
    let width = lease.threads();
    let wanted = lease.record().ticket.ask.threads_max;
    let wake = watch.wake();
    let turns = grant.turns.clone();
    let result = lease.run_to_end_watching(
        &argv,
        memory_wait,
        role,
        setup,
        |command| {
            *started = true;
            command.observe_command(move |_, _| {
                wake();
                true
            });
            |_: &Path| {}
        },
        |lease, wait| {
            watch.during(
                lease,
                (turns, allowance),
                (width, wanted),
                &AtomicU32::new(width),
                |_| wait(),
            )
        },
    );
    match &result {
        Err(_) if *started => {
            grant.keep("the command's retirement was not proved");
        }
        _ => {
            if let Err(why) = grant.end()
                && result.is_ok()
            {
                return Err(fastgate_diag::Diagnostic::error(
                    &fastgate_diag::codes::queue::COMMAND_NOT_RUN,
                    why,
                )
                .boxed());
            }
        }
    }
    result
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn a_command_uses_one_implicit_job_and_returns_only_idle_tokens() {
        use std::io::{Read, Write};
        use std::os::unix::fs::OpenOptionsExt;
        let root = tempfile::tempdir().unwrap();
        let allowance = Allowance {
            memory: 64 << 20,
            most: None,
        };
        let grant = turn_for(root.path(), allowance, 1, 8).unwrap();
        let mut pipe = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32)
            .open(grant.tokens().unwrap())
            .unwrap();
        assert_eq!(grant.jobs(), Some(1));
        assert_eq!(grant.turns.width(Some(8)), Ok(8));
        let mut running = [0; 4];
        pipe.read_exact(&mut running).unwrap();
        assert_eq!(grant.turns.width(Some(2)), Ok(5));
        let mut back = std::fs::OpenOptions::new()
            .write(true)
            .open(grant.tokens().unwrap().with_extension("back"))
            .unwrap();
        back.write_all(&running).unwrap();
        // One of these four jobs was still funded. It becomes available
        // only after the table has taken the three excess jobs.
        let mut reads = [rustix::event::PollFd::new(
            &pipe,
            rustix::event::PollFlags::IN,
        )];
        let timeout = std::time::Duration::from_secs(3).try_into().unwrap();
        assert_eq!(rustix::event::poll(&mut reads, Some(&timeout)), Ok(1));
        assert_eq!(grant.turns.width(None), Ok(2));
        assert_eq!(grant.end_build(), Ok(8));
    }
}
