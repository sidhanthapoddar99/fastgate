//! Run the project's own `custom` commands of a lint, format or typecheck rung alongside the
//! built-in checks in standalone `fastgate lint` and `fastgate typecheck`.

use super::{Kind, header};
use crate::commands::{load_args, run};
use crate::frame::{
    emit::{self, Printed},
    events,
    spec::{Ctx, Exit, Failure, Outcome},
};
use crate::runview::verdict;
use clap::ArgMatches;
use fastgate_diag::{Diagnostic, codes};
use fastgate_exec::process::guard::Guard;
use fastgate_workspace::config::Loaded;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::time::Instant;

/// Runs `targets` through `fastgate run` and joins their verdict and report into `report`.
pub(super) fn run_and_merge(
    ctx: &Ctx<'_>,
    args: &ArgMatches,
    loaded: Loaded,
    (kind, reference, base): (Kind, &str, &str),
    native_no_work: bool,
    targets: &[String],
    report: Outcome,
) -> Result<Outcome, Failure> {
    let started = Instant::now();
    let mut argv: Vec<OsString> = vec!["run".into(), "--json".into()];
    if args.get_flag("no-cache") {
        argv.push("--no-cache".into());
    }
    argv.extend(load_args::given(args));
    argv.push("--".into());
    argv.extend(targets.iter().map(OsString::from));
    let matches = (run::SPEC.command)()
        .arg(
            clap::Arg::new("json")
                .long("json")
                .action(clap::ArgAction::SetTrue),
        )
        .try_get_matches_from(&argv)
        .map_err(|err| run::fault(format!("could not build command args: {err}")))?;
    let prepared = (Guard::from_env()?, loaded);
    let run_ctx = Ctx {
        run_worker: None,
        run_config: None,
        path: vec!["run".into()],
        json: true,
        ..ctx.clone()
    };
    let ran = run::run_with_command(&run_ctx, &matches, &prepared, &argv);
    let (cmd_exit, mut cmd_doc) = serialize_run(ran);
    let elapsed_ms = fastgate_base::time::millis(started.elapsed());
    let mut printed = Printed::new(cmd_exit, String::new(), String::new());
    verdict::add(
        &mut printed,
        &mut cmd_doc,
        elapsed_ms,
        None,
        events::Mode::Agent,
    );
    let cmd_exit = printed.exit;
    merge(
        ctx.json,
        (kind, reference, base),
        native_no_work,
        report,
        (cmd_exit, cmd_doc),
    )
}

fn serialize_run(ran: Result<Outcome, Failure>) -> (u8, Value) {
    let printed = match ran {
        Ok(outcome) => emit::bounded_result(true, "run", outcome, emit::JOB_REPORT_LIMIT),
        Err(failure) => Ok(emit::result(true, "run", Err(failure))),
    };
    let parsed = printed.and_then(|printed| {
        serde_json::from_str::<Value>(&printed.stdout)
            .map(|doc| (printed.exit, doc))
            .map_err(std::io::Error::other)
    });
    parsed.unwrap_or_else(|error| {
        let why = run::fault(format!(
            "the report of the check's custom commands could not be read ({error})"
        ));
        let (diagnostics, exit) = (why.diagnostics(), why.exit_code());
        (3, emit::diagnostics_envelope("run", &diagnostics, exit))
    })
}

fn merge(
    json_mode: bool,
    (kind, reference, base): (Kind, &str, &str),
    native_no_work: bool,
    mut report: Outcome,
    (cmd_exit, cmd_doc): (u8, Value),
) -> Result<Outcome, Failure> {
    let combined = worse_exit(report.exit_code(json_mode), cmd_exit);
    let diag = command_error(kind, cmd_exit);
    let cmd_text = if json_mode {
        String::new()
    } else {
        let says = events::Says {
            notes: true,
            warnings: true,
            ..events::Says::default()
        };
        events::agent_result(&cmd_doc, events::MAX_OUTPUT, says)
    };
    if let Some(printed) = report.supervised_output() {
        return merge_supervised(
            json_mode,
            native_no_work,
            (combined, diag),
            (cmd_doc, cmd_text),
            printed,
        )
        .map(|()| report);
    }
    let text = merge_text(
        json_mode,
        (kind, reference, base),
        native_no_work,
        report.parts().0,
        &cmd_text,
    );
    if native_no_work {
        report = report.field("outcome", "checked");
    }
    Ok(report
        .text(text)
        .field("commands", cmd_doc)
        .diagnostics(diag)
        .exit(exit_of(combined)))
}

fn merge_supervised(
    json_mode: bool,
    native_no_work: bool,
    (combined, diag): (u8, Option<Diagnostic>),
    (cmd_doc, cmd_text): (Value, String),
    printed: &mut Printed,
) -> Result<(), Failure> {
    printed.exit = combined;
    if json_mode {
        let mut doc: Value = serde_json::from_str(&printed.stdout)
            .map_err(|e| run::fault(format!("unreadable check report: {e}")))?;
        doc["commands"] = cmd_doc;
        if native_no_work {
            doc["outcome"] = json!("checked");
        }
        if let Some(diag) = &diag
            && let Some(list) = doc["diagnostics"].as_array_mut()
            && !list.iter().any(|d| d["severity"] == "error")
        {
            let rendered = serde_json::to_value(crate::frame::render::json(diag))
                .map_err(|e| run::fault(format!("unreadable diagnostic: {e}")))?;
            list.push(rendered);
        }
        doc["exit_code"] = json!(combined);
        doc["ok"] = json!(combined == 0);
        let limit = fastgate_exec::process::capture::MAX_OUTPUT;
        printed.stdout = emit::bounded_json(&doc, limit)
            .map_err(|_| run::fault("the check report exceeded the output limit"))?;
    } else {
        if !printed.stdout.is_empty() && !printed.stdout.ends_with('\n') {
            printed.stdout.push('\n');
        }
        printed.stdout.push_str(&cmd_text);
    }
    Ok(())
}

fn merge_text(
    json_mode: bool,
    (kind, reference, base): (Kind, &str, &str),
    native_no_work: bool,
    existing: &str,
    cmd_text: &str,
) -> String {
    if json_mode {
        return String::new();
    }
    if native_no_work {
        format!("{}{cmd_text}", header(kind, reference, base))
    } else if existing.is_empty() || existing.ends_with('\n') {
        format!("{existing}{cmd_text}")
    } else {
        format!("{existing}\n{cmd_text}")
    }
}

fn command_error(kind: Kind, cmd_exit: u8) -> Option<Diagnostic> {
    match cmd_exit {
        0 | 130 => None,
        1 => Some(Diagnostic::error(
            &codes::lint::FINDINGS,
            format!("a {} command failed", kind.label()),
        )),
        _ => Some(Diagnostic::error(
            &codes::queue::COMMAND_NOT_RUN,
            format!("a {} command could not run", kind.label()),
        )),
    }
}

fn worse_exit(a: u8, b: u8) -> u8 {
    let rank = |code: u8| match code {
        0 => 0,
        2 => 1,
        3 => 2,
        1 => 3,
        130 => 4,
        _ => 2,
    };
    if rank(b) > rank(a) { b } else { a }
}

fn exit_of(code: u8) -> Exit {
    match code {
        0 => Exit::Passed,
        1 => Exit::Failed,
        2 => Exit::Usage,
        130 => Exit::Interrupted,
        _ => Exit::CouldNotRun,
    }
}
