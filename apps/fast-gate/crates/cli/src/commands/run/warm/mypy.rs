//! Compare the full native mypy unit with the same install's daemon and diagnostics.

use super::{Execution, Tool, identity, server};
use crate::frame::spec::Outcome;
use fast_gate_config::Loaded;
use fast_gate_git::Repo;
use fast_gate_lint::{Job, Scope, Unit, finding::Place, inputs};
use serde_json::Value;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

mod configuration;
mod qualified;
pub(crate) use qualified::{Qualified, WarmPass};

pub(super) struct Native<'a> {
    unit: &'a Unit,
    version: &'a str,
}

impl Native<'_> {
    pub(super) fn executable(&self) -> &str {
        program(self.unit)
    }

    pub(super) fn evidence(
        &self,
        inputs: &mut identity::Inputs,
        root: &Path,
        cwd: &Path,
    ) -> io::Result<()> {
        inputs.field(self.version);
        let path = std::env::var_os("PATH");
        inputs.program(cwd, program(self.unit), path.as_deref())?;
        configuration::track(self.unit, root, inputs)
    }
}

pub(crate) fn report(
    loaded: &Loaded,
    repo: &Repo,
    job: &Job<'_>,
    files: &[String],
    report: &mut Outcome,
) {
    let Some(printed) = report.supervised_output() else {
        return;
    };
    if printed.exit > 1 || printed.signal.is_some() {
        return;
    }
    let Ok(mut document) = serde_json::from_str::<Value>(&printed.stdout) else {
        return;
    };
    let row = &document["units"][0];
    let Some(compare) = prepare(loaded, repo, job, files, row) else {
        return;
    };
    document["warm_tool"] = compare;
    printed.stdout = format!("{document:#}\n");
}

pub(crate) fn unavailable(report: &mut Outcome, target: &str, why: io::Error) {
    let Some(printed) = report.supervised_output() else {
        return;
    };
    let Ok(mut document) = serde_json::from_str::<Value>(&printed.stdout) else {
        return;
    };
    let row = &document["units"][0];
    if row["name"] != target {
        return;
    }
    document["warm_tool"] = serde_json::json!({
        "tool": "dmypy", "target": target, "cold_ms": row["millis"],
        "comparison": super::scope::ComparisonResult::Unavailable { why: why.to_string() },
    });
    printed.stdout = format!("{document:#}\n");
}

fn prepare(
    loaded: &Loaded,
    repo: &Repo,
    job: &Job<'_>,
    files: &[String],
    row: &Value,
) -> Option<Value> {
    let unit = job.unit;
    if unit.tool != fast_gate_lint::Tool::Mypy
        || !matches!(job.scope, Scope::Full)
        || row["name"] != unit.name
    {
        return None;
    }
    let _lock = super::super::ordinary_cache::checkout_lock(&repo.git_dir, true).ok()?;
    let expected = expected(row)?;
    let cwd = unit.cwd(&loaded.root);
    let args = argv(
        unit,
        &cwd,
        inputs::paths(unit, &loaded.root, files).ok()?.given,
    )?;
    let home = fast_gate_home::Home::open(&fast_gate_home::locate().ok()?).ok()?;
    let project = crate::runview::project_id_with(loaded, || Ok(repo.common_dir()?)).ok()?;
    if !independent_queue(&home).ok()? {
        return None;
    }
    let execution = Execution {
        loaded,
        cwd: &cwd,
        env: None,
        tool: Tool::Dmypy,
        argv: &args,
        timeout: job.limit,
        width: 1,
        native: Some(Native {
            unit,
            version: row["version"].as_str()?,
        }),
    };
    let place = Place {
        root: &loaded.root,
        cwd: &cwd,
    };
    let result = execution.compare(&home, &project, execution.identity(), |checked| {
        Ok(expected == observed(checked, place)?)
    });
    Some(serde_json::json!({
        "tool": "dmypy",
        "target": unit.name,
        "cold_ms": row["millis"],
        "comparison": result,
    }))
}

fn independent_queue(home: &fast_gate_home::Home) -> io::Result<bool> {
    let (queue, _) = crate::commands::queue::open_for(home)
        .map_err(|_| io::Error::other("the mypy scope could not verify its queue"))?;
    if queue.enclosing().map_err(io::Error::other)?.is_some() {
        return Ok(false);
    }
    // The cgroup can be owned by a parent grant even when no lease variable reached this process.
    let mut route = queue.clone();
    let inherited = route.enclosing_for_run(false).map_err(io::Error::other)?;
    Ok(inherited.is_none() && route.child_thread_share().is_none())
}

fn expected(row: &Value) -> Option<(bool, Vec<String>)> {
    let passed = match row["status"].as_str()? {
        "passed" => true,
        "failed" => false,
        _ => return None,
    };
    Some((passed, findings(row["findings"].as_array()?)))
}

fn observed(result: &server::Checked, place: Place<'_>) -> io::Result<(bool, Vec<String>)> {
    let raw = std::str::from_utf8(&result.output).map_err(io::Error::other)?;
    let raw = diagnostics(raw);
    let seen = fast_gate_lint::parse::mypy_findings(raw, place)
        .map_err(|_| io::Error::other("the mypy daemon did not return structured diagnostics"))?;
    let seen = serde_json::to_value(seen).map_err(io::Error::other)?;
    let seen = seen
        .as_array()
        .ok_or_else(|| io::Error::other("invalid mypy findings"))?;
    Ok((result.exit == 0, findings(seen)))
}

fn diagnostics(raw: &str) -> &str {
    let raw = raw
        .strip_prefix("Restarting: configuration changed\nDaemon stopped\n")
        .unwrap_or(raw);
    raw.strip_prefix("Daemon started\n").unwrap_or(raw)
}

fn findings(seen: &[Value]) -> Vec<String> {
    let mut seen: Vec<_> = seen.iter().map(Value::to_string).collect();
    seen.sort_unstable();
    seen
}

fn argv(unit: &Unit, cwd: &Path, files: Vec<String>) -> Option<Vec<String>> {
    if !unit.launcher.is_empty() {
        return None;
    }
    let executable =
        identity::program(cwd, program(unit), std::env::var_os("PATH").as_deref()).ok()?;
    let python = console_python(executable)?;
    let mut argv = vec![
        python.to_str()?.to_owned(),
        "-I".into(),
        "-B".into(),
        "-m".into(),
        "mypy.dmypy".into(),
    ];
    argv.extend(unit.args.iter().cloned());
    argv.extend(["-O", "json", "--no-error-summary", "--no-color-output"].map(str::to_owned));
    argv.extend(files);
    eligible(&argv).then_some(argv)
}

fn program(unit: &Unit) -> &str {
    unit.executable.as_deref().unwrap_or("mypy")
}

fn console_python(executable: PathBuf) -> Option<PathBuf> {
    let mut bytes = [0; 256];
    let read = File::open(executable).ok()?.read(&mut bytes).ok()?;
    let path = std::str::from_utf8(&bytes[..read])
        .ok()?
        .split_once('\n')?
        .0
        .strip_prefix("#!")?;
    let path = PathBuf::from(path);
    path.is_absolute().then_some(path)
}

pub(super) fn eligible(argv: &[String]) -> bool {
    matches!(argv, [python, isolated, bytecode, module, name, ..]
        if Path::new(python).file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with("python"))
            && isolated == "-I" && bytecode == "-B" && module == "-m" && name == "mypy.dmypy")
}

pub(super) fn scope_args(argv: &mut Vec<String>, scratch: &Path) -> io::Result<()> {
    let status = scratch.join("mypy-status.json");
    let status = status
        .to_str()
        .ok_or_else(|| io::Error::other("the mypy daemon folder is not text"))?;
    argv.splice(
        5..5,
        ["--status-file", status, "run", "--timeout", "40", "--"].map(str::to_owned),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn dmypy_control_lines_are_removed_from_a_config_restart() {
        let output = "Restarting: configuration changed\nDaemon stopped\nDaemon started\n";
        assert_eq!(super::diagnostics(&format!("{output}{{}}\n")), "{}\n");
    }
}
