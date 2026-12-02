//! Tool-specific launch environment and the granted CPU lanes.

mod affinity;

use crate::run::Control;
use fast_gate_process::process::capture::{ByteBudget, MAX_OUTPUT, Output, Session};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

pub(crate) use affinity::set_lane;
pub use fast_gate_process::process::capture::Failed;

pub fn run(
    argv: &[String],
    env: &[(String, String)],
    cwd: &Path,
    cores: usize,
    limit: Duration,
    control: Control<'_>,
    checker_arg: Option<usize>,
) -> Result<Output, Failed> {
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| Failed::Start("the launcher is empty".into()))?;
    let mut command = Command::new(program);
    command
        .args(args)
        .envs(env.iter().map(|(key, value)| (key, value)))
        .current_dir(cwd)
        .env_remove("RUFF_OUTPUT_FILE")
        .env("NO_COLOR", "1")
        .env("FORCE_COLOR", "0");
    if env.iter().any(|(key, _)| key == "TY_MAX_PARALLELISM") {
        command
            .env_remove("TY_LOG")
            .env_remove("TY_LOG_PROFILE")
            .env_remove("TY_CONFIG_FILE")
            .env_remove("RAYON_NUM_THREADS")
            .env("TY_UV", "off");
    }
    match control.session {
        Some(session) => capture(&command, cores, limit, session, control, checker_arg),
        None => capture(
            &command,
            cores,
            limit,
            &Session::new()?,
            control,
            checker_arg,
        ),
    }
}

fn capture(
    command: &Command,
    cores: usize,
    limit: Duration,
    session: &Session,
    control: Control<'_>,
    checker_arg: Option<usize>,
) -> Result<Output, Failed> {
    let bytes = control.report_budget.map_or_else(
        || ByteBudget::new(MAX_OUTPUT),
        |budget| budget.capture_budget(),
    );
    let run = || {
        if let (Some(index), Some(cpu), Some(check)) =
            (checker_arg, control.compiler_cpu, control.before_child)
        {
            return session.run_compiler(command, limit, bytes, check, cpu, index);
        }
        session.run_checked(
            command,
            false,
            Vec::new(),
            limit,
            bytes,
            control.before_child,
        )
    };
    if control.inherit_affinity {
        run()
    } else {
        affinity::within(cores.max(1), run)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn sh(script: &str, limit: Duration) -> Result<Output, Failed> {
        let argv = ["sh", "-c", script].map(str::to_owned);
        run(
            &argv,
            &[],
            Path::new("."),
            1,
            limit,
            Control::default(),
            None,
        )
    }

    #[test]
    fn both_outputs_the_code_and_the_environment_come_through() {
        let argv = ["sh", "-c", "echo out $X; echo err >&2; exit 3"].map(str::to_owned);
        let env = [("X".to_owned(), "1".to_owned())];
        let out = run(
            &argv,
            &env,
            Path::new("."),
            1,
            Duration::from_secs(10),
            Control::default(),
            None,
        )
        .expect("ran");
        assert_eq!(
            (out.code, out.stdout.as_str(), out.stderr.as_str()),
            (Some(3), "out 1\n", "err\n")
        );
    }

    #[test]
    fn a_missing_program_and_a_hung_one_are_failures() {
        let argv = ["fast-gate-no-such-tool".to_owned()];
        let missing = run(
            &argv,
            &[],
            Path::new("."),
            1,
            Duration::from_secs(5),
            Control::default(),
            None,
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
