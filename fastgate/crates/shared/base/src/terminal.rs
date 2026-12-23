//! What this process can tell about the terminal it runs on, and the stop that a shell offers.

/// Whether this process leads the foreground job of the terminal on stdin: it heads its own process
/// group and that group holds the terminal. An interactive shell gives each command typed at its
/// prompt such a group; a command a script runs stays in the script's group. `None` where the
/// platform has no foreground job to ask about.
pub fn leads_foreground() -> Option<bool> {
    #[cfg(unix)]
    return Some(leads(
        rustix::process::getpid().as_raw_nonzero().get(),
        rustix::process::getpgrp().as_raw_nonzero().get(),
        rustix::termios::tcgetpgrp(std::io::stdin())
            .ok()
            .map(|group| group.as_raw_nonzero().get()),
    ));
    #[cfg(windows)]
    None
}

/// How a command came to its terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Typed {
    /// An interactive shell started it, or the script or pipeline it is in, as a job.
    AtPrompt,
    /// It has a terminal, and no shell gave it a job there, as under a program that opens a
    /// terminal for one command.
    Unclear,
    NoTerminal,
}

/// Whether this command was typed at a prompt. A shell with job control gives each job a process
/// group of its own, and a command that a program starts stays in the group that leads the session.
pub fn typed() -> Typed {
    #[cfg(unix)]
    return match std::fs::File::open("/dev/tty") {
        Err(_) => Typed::NoTerminal,
        Ok(_) if rustix::process::getsid(None) == Ok(rustix::process::getpgrp()) => Typed::Unclear,
        Ok(_) => Typed::AtPrompt,
    };
    #[cfg(windows)]
    match std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        true => Typed::AtPrompt,
        false => Typed::NoTerminal,
    }
}

/// Stops this process as Ctrl+Z does and returns once a shell lets it go on. The caller's own
/// thread gets the signal, so nothing after the call runs before the stop. Where no shell could
/// let it go on, the system ignores the signal and this returns at once.
pub fn stop_here() -> std::io::Result<()> {
    #[cfg(unix)]
    nix::sys::signal::raise(nix::sys::signal::Signal::SIGTSTP)?;
    Ok(())
}

/// Tells this process that the size of its terminal changed, which ends a wait for the next key in
/// a program that listens for it.
#[cfg(unix)]
pub fn say_resized() -> std::io::Result<()> {
    nix::sys::signal::raise(nix::sys::signal::Signal::SIGWINCH)?;
    Ok(())
}

/// Does `work`, in which another program has the terminal on stdin. What was typed before is
/// dropped, so it answers no question of that program, and the terminal's modes are after it as
/// they were, also when the program was stopped while it hid what is typed.
pub fn lent<T>(work: impl FnOnce() -> T) -> T {
    #[cfg(unix)]
    {
        use rustix::termios::{OptionalActions, QueueSelector, tcflush, tcgetattr, tcsetattr};
        let stdin = std::io::stdin();
        let modes = tcgetattr(&stdin);
        let _ = tcflush(&stdin, QueueSelector::IFlush);
        let done = work();
        if let Ok(modes) = modes {
            let _ = tcsetattr(&stdin, OptionalActions::Drain, &modes);
        }
        done
    }
    #[cfg(windows)]
    work()
}

/// Whether process `pid`, in group `group`, leads the terminal's foreground group `foreground`.
#[cfg(any(unix, test))]
fn leads(pid: i32, group: i32, foreground: Option<i32>) -> bool {
    pid == group && foreground == Some(group)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_head_of_the_foreground_group_leads_it() {
        assert!(
            leads(40, 40, Some(40)),
            "a command typed at an interactive prompt"
        );
        assert!(
            !leads(41, 40, Some(40)),
            "a command a script runs, in the script's group"
        );
        assert!(!leads(40, 40, Some(39)), "a job in the background");
        assert!(
            !leads(40, 40, None),
            "a terminal that is not its controlling terminal"
        );
    }

    #[test]
    fn the_answer_is_a_yes_or_no_only_where_a_foreground_job_exists() {
        assert_eq!(leads_foreground().is_some(), cfg!(unix));
    }
}
