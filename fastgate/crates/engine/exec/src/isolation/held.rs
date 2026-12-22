//! A process started inside its unit that has run none of its workload yet. It waits behind a
//! startup shell that reads one line from its standard input, so nothing it was asked to run
//! starts before its maker lets it, and a process that could not be placed is killed before it
//! ran anything.

use crate::isolation::systemd::cgroup::manager;
use crate::isolation::systemd::client::signal_child;
use fastgate_base::process::Identity;
use std::ffi::OsString;
use std::io::{self, Write};
use std::process::{Child, Command, Stdio};

/// What runs once a held process is let go, for a backend that acts on its work then.
pub(crate) type Then = Box<dyn FnOnce(&Identity) + Send>;

/// Started, placed in its unit, and holding before its workload.
pub struct Held {
    child: Child,
    identity: Identity,
    then: Option<Then>,
}

/// A process let run its workload.
pub struct Running {
    pub child: Child,
    pub identity: Identity,
}

impl Held {
    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// Lets the workload start, then closes its standard input.
    pub fn release(mut self) -> io::Result<Running> {
        let written = self
            .child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("the held process has no start pipe"))
            .and_then(|mut gate| gate.write_all(b"start\n"));
        if let Err(why) = written {
            abandon(self.child);
            return Err(why);
        }
        if let Some(then) = self.then.take() {
            then(&self.identity);
        }
        Ok(Running {
            child: self.child,
            identity: self.identity,
        })
    }

    /// Kills a process that ran nothing and waits for it.
    pub fn abandon(self) {
        abandon(self.child);
    }
}

fn abandon(mut child: Child) {
    let _ = signal_child(&child, rustix::process::Signal::KILL);
    let _ = child.wait();
}

/// Where a held command starts: through `systemd-run` in a scope of its own, in a process group of
/// its own, or in this process's.
pub(crate) enum Place {
    Scope,
    #[cfg(any(test, feature = "test-isolation"))]
    OwnGroup,
    Beside,
}

/// The command a backend starts: `prefix`, then `command`'s program and arguments, with
/// `command`'s variables, folder and the `extra` variables. Its output goes nowhere and its
/// errors to this process's, and it waits on a pipe for its start.
pub(crate) fn launch(
    prefix: Vec<String>,
    command: &Command,
    extra: &[(String, String)],
    place: Place,
) -> io::Result<Child> {
    use std::os::unix::process::CommandExt;
    let mut argv: Vec<OsString> = prefix.into_iter().map(OsString::from).collect();
    argv.push(command.get_program().to_owned());
    argv.extend(command.get_args().map(ToOwned::to_owned));
    let mut start = Command::new(&argv[0]);
    start.args(&argv[1..]);
    for (name, value) in command.get_envs() {
        match value {
            Some(value) => start.env(name, value),
            None => start.env_remove(name),
        };
    }
    start.envs(extra.iter().map(|(name, value)| (name, value)));
    if let Some(dir) = command.get_current_dir() {
        start.current_dir(dir);
    }
    match place {
        Place::Scope => manager::start_scope(&mut start),
        #[cfg(any(test, feature = "test-isolation"))]
        Place::OwnGroup => {
            start.process_group(0);
        }
        Place::Beside => {}
    }
    start
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit());
    fastgate_base::reaper::spawn(&mut start)
}

/// A started child as held: named by its identity, or killed when it cannot be named.
pub(crate) fn hold(child: Child, then: Option<Then>) -> io::Result<Held> {
    match Identity::of(child.id()) {
        Ok(Some(identity)) => Ok(Held {
            child,
            identity,
            then,
        }),
        Ok(None) => {
            abandon(child);
            Err(io::Error::other(
                "the held process ended before it was named",
            ))
        }
        Err(why) => {
            abandon(child);
            Err(why)
        }
    }
}

/// Kills a started child whose placement failed, and returns why.
pub(crate) fn refuse(child: Child, why: String) -> io::Error {
    abandon(child);
    io::Error::other(why)
}
