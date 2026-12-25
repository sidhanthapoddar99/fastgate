//! Starts one pytest process and waits for its end.

use fastgate_base::fs::claimed::Claimed;
use fastgate_exec::process::capture::MAX_OUTPUT;
use fastgate_run::process::{Launcher, NativeCase};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How many of the last bytes of a process's output are kept to explain its end.
const KEPT: usize = 16 << 10;

/// One process that is ready to start.
pub(super) struct Ready {
    pub argv: Vec<String>,
    pub env: Vec<(String, String)>,
    pub events: PathBuf,
    /// Where the process looks for the files after which it ends.
    pub ends: Option<PathBuf>,
    /// The folder of the claims on its files.
    pub claims: Option<PathBuf>,
}

/// How one process ended.
#[derive(Default)]
pub(crate) struct Ended {
    pub exit: Option<i32>,
    /// The signal that ended it, by number.
    pub signal: Option<i32>,
    /// It reached the target's time limit.
    pub killed: bool,
    /// Processes it had started outlived it.
    pub left: bool,
    pub wall: Duration,
    /// The end of what it printed.
    pub said: String,
}

pub(super) type Done = fastgate_diag::Result<(Ended, String)>;

impl Ready {
    /// The one process of the target, whose output goes to the log as it comes.
    pub(super) fn alone(&self, launcher: &Launcher, cap: Duration) -> Done {
        let said = RefCell::new(String::new());
        let keep = |line: &str| {
            let mut said = said.borrow_mut();
            said.push_str(line);
            said.push('\n');
            if said.len() > 2 * KEPT {
                *said = end_of(&said).to_owned();
            }
            true
        };
        let mut errors = |line: &str| _ = keep(line);
        let ended = launcher.run_observed(
            &self.argv,
            &self.env,
            cap,
            &mut |line| keep(line),
            &mut errors,
        )?;
        let ended = Ended {
            exit: ended.exit,
            signal: ended.signal,
            killed: ended.killed,
            left: false,
            wall: ended.wall,
            said: said.into_inner(),
        };
        Ok((ended, String::new()))
    }

    /// One process of several. Each has a process tree of its own, so one that is killed or
    /// crashes leaves the others alone. Its output goes to the log when all have ended.
    pub(super) fn beside(
        &self,
        launcher: &Launcher,
        folder: &Claimed,
        cwd: &Path,
        cap: Duration,
        copy: Option<&fastgate_run::database::Copy>,
    ) -> Done {
        let own = launcher.native_case_folder(folder, "pytest")?;
        let ended = launcher
            .native_case(NativeCase {
                cwd,
                folder: &own,
                argv: &self.argv,
                extra_env: &self.env,
                own_values: false,
                copy,
                cap,
                bytes: MAX_OUTPUT,
                low: false,
                stop: None,
                pooled: false,
            })
            .finished?;
        // A line that a crash cut off must not run into the first one of the other stream.
        let output = [&ended.stdout, &ended.stderr]
            .map(|text| String::from_utf8_lossy(text))
            .join("\n");
        let mut said = end_of(&output).to_owned();
        if let Some(left) = ended.left {
            said.push_str(&format!("\n{}", left.said("the pytest process")));
            launcher.keep_longest(left);
        }
        let end = Ended {
            exit: ended.exit,
            signal: ended.signal,
            killed: ended.timed_out,
            left: ended.leaked || ended.survivors,
            wall: ended.wall,
            said,
        };
        Ok((end, output))
    }
}

fn end_of(text: &str) -> &str {
    &text[text.ceil_char_boundary(text.len().saturating_sub(KEPT))..]
}
