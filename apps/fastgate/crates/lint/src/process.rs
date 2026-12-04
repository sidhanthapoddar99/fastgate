//! Tool-specific launch environment, the granted CPU lanes, and the recorder a context may ask
//! for, which runs every child closed behind the narrow tracer and changes no verdict.

mod affinity;
mod join;
mod recording;
mod traced;

use crate::run::Control;
use fastgate_process::process::capture::{
    ByteBudget, CompilerCpu, MAX_OUTPUT, Output, RecordedLaunchFacts, Recorder, Session, WorkCheck,
};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

pub(crate) use affinity::set_lane;
pub use fastgate_process::process::capture::Failed;
pub use recording::{Cost, Log, Record, Recording, UnitRecord};
pub(crate) use recording::{Role, Target};

#[derive(Clone, Copy)]
pub(crate) struct CargoLaunch<'a> {
    pub workspace: Option<&'a Path>,
    pub cold_mount: Option<&'a fastgate_observe::ColdCargoMount>,
    pub script_temp: Option<&'a fastgate_process::stable_temp::StableTemp>,
}

/// One child of a unit: what to start, where, and under which grant.
pub(crate) struct Launch<'a> {
    pub argv: &'a [String],
    pub cwd: &'a Path,
    pub cores: usize,
    pub limit: Duration,
    /// The index of the compiler's width argument, counted from the program.
    pub checker_arg: Option<usize>,
    /// The pinned Cargo binary is the child program, without a configured launcher.
    pub cargo: Option<CargoLaunch<'a>>,
    /// The recorded unit the child belongs to, when the context records.
    pub target: Target<'a>,
}

pub(crate) fn run(
    launch: Launch<'_>,
    configure: impl FnOnce(&mut Command),
    control: Control<'_>,
) -> Result<Output, Failed> {
    let command = command(&launch, configure)?;
    let owned;
    let session = match control.session {
        Some(session) => session,
        None => {
            owned = Session::new()?;
            &owned
        }
    };
    let capture = Capture {
        command: &command,
        session,
        limit: launch.limit,
        control,
        checker_arg: launch.checker_arg,
        cargo: launch.cargo,
    };
    let run = || match control.recording {
        Some(recording) => traced::run(&capture, recording, launch.target),
        None => capture.plain(),
    };
    if control.inherit_affinity {
        run()
    } else {
        affinity::within(launch.cores.max(1), run)
    }
}

/// The child's command, with the settings every tool takes and then the tool's own.
pub(crate) fn command(
    launch: &Launch<'_>,
    configure: impl FnOnce(&mut Command),
) -> Result<Command, Failed> {
    let (program, args) = launch
        .argv
        .split_first()
        .ok_or_else(|| Failed::Start("the launcher is empty".into()))?;
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(launch.cwd)
        .env_remove("RUFF_OUTPUT_FILE")
        .env("NO_COLOR", "1")
        .env("FORCE_COLOR", "0");
    configure(&mut command);
    Ok(command)
}

/// One child's capture, started as it always was, or closed behind a recorder's words.
struct Capture<'a> {
    command: &'a Command,
    session: &'a Session,
    limit: Duration,
    control: Control<'a>,
    checker_arg: Option<usize>,
    cargo: Option<CargoLaunch<'a>>,
}

struct ClosedOutput {
    output: Result<Output, Failed>,
    facts: Option<RecordedLaunchFacts>,
}

impl<'a> Capture<'a> {
    fn plain(&self) -> Result<Output, Failed> {
        self.plain_with_limit(self.limit)
    }

    fn plain_with_limit(&self, limit: Duration) -> Result<Output, Failed> {
        if let Some((check, cpu, index)) = self.compiler() {
            return self
                .session
                .run_compiler(self.command, limit, self.bytes(), check, cpu, index);
        }
        self.session.run_checked(
            self.command,
            false,
            Vec::new(),
            limit,
            self.bytes(),
            self.control.before_child,
        )
    }

    fn closed(
        &self,
        recorder: &mut Recorder<'_>,
        bytes: ByteBudget,
        measure: bool,
    ) -> ClosedOutput {
        let mut recorded = self.session.recorded_native(recorder);
        if measure {
            recorded = recorded.with_launch_facts();
        }
        let output = if let Some((check, cpu, index)) = self.compiler() {
            recorded.run_compiler(self.command, self.limit, bytes, check, cpu, index)
        } else {
            recorded.run_checked(
                self.command,
                false,
                self.limit,
                bytes,
                self.control.before_child,
            )
        };
        ClosedOutput {
            output,
            facts: recorded.take_launch_facts().and_then(Result::ok),
        }
    }

    /// The compiler's loan, when the child takes its width argument under one.
    fn compiler(&self) -> Option<(WorkCheck<'a>, &'a dyn CompilerCpu, usize)> {
        match (
            self.checker_arg,
            self.control.compiler_cpu,
            self.control.before_child,
        ) {
            (Some(index), Some(cpu), Some(check)) => Some((check, cpu, index)),
            _ => None,
        }
    }

    fn bytes(&self) -> ByteBudget {
        self.control.report_budget.map_or_else(
            || ByteBudget::new(MAX_OUTPUT),
            |budget| budget.capture_budget(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn launch(argv: &[String], limit: Duration) -> Launch<'_> {
        Launch {
            argv,
            cwd: Path::new("."),
            cores: 1,
            limit,
            checker_arg: None,
            cargo: None,
            target: Target {
                unit: "unit",
                root: Path::new("."),
                role: Role::Check,
            },
        }
    }

    fn sh(script: &str, limit: Duration) -> Result<Output, Failed> {
        let argv = ["sh", "-c", script].map(str::to_owned);
        run(launch(&argv, limit), |_| {}, Control::default())
    }

    #[test]
    fn both_outputs_the_code_and_the_environment_come_through() {
        let argv = ["sh", "-c", "echo out $X; echo err >&2; exit 3"].map(str::to_owned);
        let out = run(
            launch(&argv, Duration::from_secs(10)),
            |command| {
                command.env("X", "1");
            },
            Control::default(),
        )
        .expect("ran");
        assert_eq!(
            (out.code, out.stdout.as_str(), out.stderr.as_str()),
            (Some(3), "out 1\n", "err\n")
        );
    }

    #[test]
    fn a_missing_program_and_a_hung_one_are_failures() {
        let argv = ["fastgate-no-such-tool".to_owned()];
        let missing = run(
            launch(&argv, Duration::from_secs(5)),
            |_| {},
            Control::default(),
        );
        assert!(matches!(missing, Err(Failed::Start(_))));
        // The deadline includes startup, and the stop must reach the pipe-holding grandchild
        // if the launcher got as far as exec.
        let limit = Duration::from_millis(100);
        let hung = sh("sleep 30 & sleep 30", limit);
        assert!(
            matches!(hung, Err(Failed::Timeout(actual)) if actual == limit),
            "{hung:?}"
        );
    }

    #[test]
    fn a_launcher_that_exits_while_its_child_holds_the_pipe_does_not_hang() {
        let start = Instant::now();
        let r = sh("sleep 30 & exit 0", Duration::from_secs(60));
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{:?}",
            start.elapsed()
        );
        assert!(
            matches!(r, Err(Failed::Incomplete(_))),
            "output still held open is no report"
        );
    }

    #[test]
    fn output_past_the_budget_is_not_a_report() {
        let r = sh("head -c 80000000 /dev/zero", Duration::from_secs(60));
        assert!(matches!(r, Err(Failed::Incomplete(_))));
    }
}
