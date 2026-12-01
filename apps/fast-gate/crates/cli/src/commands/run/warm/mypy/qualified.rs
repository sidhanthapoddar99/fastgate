//! Recheck a cold native receipt before a daemon can supply a passing result.

use super::{Native, argv, expected, observed};
use crate::commands::run::{
    ordinary_cache,
    warm::{
        Execution, Tool,
        credit::{self, Proof},
        identity::Inputs,
        scope::{Attempt, ComparisonResult, Earn, Evidence},
        server::Checked,
    },
};
use crate::frame::spec::Outcome;
use fast_gate_config::Loaded;
use fast_gate_git::Repo;
use fast_gate_home::{Home, ProjectId, flock::FileLock};
use fast_gate_lint::{
    Job, Scope, Unit,
    finding::Place,
    inputs::{self, receipt::FileReceipt},
};
use fast_gate_queue::Queue;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{cell::RefCell, io, path::PathBuf, time::Duration};

pub(crate) struct Qualified<'a> {
    loaded: &'a Loaded,
    unit: &'a Unit,
    _lock: FileLock,
    cwd: PathBuf,
    args: Vec<String>,
    timeout: Duration,
    home: Home,
    queue: Queue,
    project: ProjectId,
    inputs: Evidence,
    sample: bool,
    fallback: RefCell<Option<Checked>>,
}

#[derive(Serialize, Deserialize)]
struct NativeProof<R, V> {
    receipt: R,
    unit: V,
    summary: V,
}

pub(crate) struct WarmPass {
    pub unit: Value,
    pub summary: Value,
    pub warm_tool: Value,
}

impl<'a> Qualified<'a> {
    pub(crate) fn prepare(
        loaded: &'a Loaded,
        repo: &Repo,
        job: &Job<'a>,
        files: &[String],
        seal: &str,
    ) -> io::Result<Option<Self>> {
        let unit = job.unit;
        if unit.tool != fast_gate_lint::Tool::Mypy
            || !matches!(job.scope, Scope::Full)
            || ["PYTHONHOME", "PYTHONPATH"]
                .into_iter()
                .any(|key| std::env::var_os(key).is_some())
        {
            return Ok(None);
        }
        let lock = ordinary_cache::checkout_lock(&repo.git_dir, true)?;
        let cwd = unit.cwd(&loaded.root);
        let args = argv(
            unit,
            &cwd,
            inputs::paths(unit, &loaded.root, files)
                .map_err(io::Error::other)?
                .given,
        )
        .ok_or_else(|| io::Error::other("the installed mypy invocation cannot be reused"))?;
        let home = Home::open(&fast_gate_home::locate().map_err(io::Error::other)?)
            .map_err(io::Error::other)?;
        let project = crate::runview::project_id_with(loaded, || Ok(repo.common_dir()?))
            .map_err(|_| io::Error::other("the mypy project could not be identified"))?;
        let (queue, _) = crate::commands::queue::open_for(&home)
            .map_err(|_| io::Error::other("the mypy scope could not verify its queue"))?;
        let scope = Execution {
            loaded,
            cwd: &cwd,
            env: None,
            tool: Tool::Dmypy,
            argv: &args,
            timeout: job.limit,
            width: 1,
            native: Some(Native {
                unit,
                version: &unit.version,
            }),
        };
        let inputs = Evidence::take(&scope, &unit.name, Some(seal))?;
        Ok(Some(Self {
            loaded,
            unit,
            _lock: lock,
            cwd,
            args,
            timeout: job.limit,
            home,
            queue,
            project,
            inputs,
            sample: credit::sample(),
            fallback: RefCell::new(None),
        }))
    }

    fn scope(&self) -> Execution<'_> {
        Execution {
            loaded: self.loaded,
            cwd: &self.cwd,
            env: None,
            tool: Tool::Dmypy,
            argv: &self.args,
            timeout: self.timeout,
            width: 1,
            native: Some(Native {
                unit: self.unit,
                version: &self.unit.version,
            }),
        }
    }

    fn place(&self) -> Place<'_> {
        Place {
            root: &self.loaded.root,
            cwd: &self.cwd,
        }
    }

    pub(crate) fn try_pass(&self) -> Option<WarmPass> {
        if self.sample {
            return None;
        }
        let mut saved = None;
        let attempt = self
            .scope()
            .try_credited(
                &self.home,
                &self.queue,
                &self.project,
                &self.inputs,
                |checked, proof| {
                    let proof: NativeProof<FileReceipt, Value> =
                        serde_json::from_slice(proof).map_err(io::Error::other)?;
                    proof.receipt.verify_publication()?;
                    let found = observed(checked, self.place())?;
                    if found != (true, Vec::new()) || expected(&proof.unit) != Some(found) {
                        return Ok(false);
                    }
                    saved = Some(proof);
                    Ok(true)
                },
            )
            .ok()?;
        let result = match attempt {
            Attempt::Cold(checked) => {
                self.fallback.replace(checked);
                return None;
            }
            Attempt::Pass(result) => result,
        };
        let mut saved = saved?;
        if let ComparisonResult::Used { warm_ms, .. } = result {
            saved.unit["millis"] = warm_ms.into();
        }
        Some(WarmPass {
            unit: saved.unit,
            summary: saved.summary,
            warm_tool: self.report(Value::Null, &result),
        })
    }

    pub(crate) fn compare(&self, receipt: &FileReceipt, report: &mut Outcome) {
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
        if row["name"] != self.unit.name || row["version"] != self.unit.version {
            return;
        }
        let Some(cold) = expected(row) else { return };
        let verify = |checked: &Checked| Ok(cold == observed(checked, self.place())?);
        let scope = self.scope();
        let result = if let Some(checked) = self.fallback.take() {
            scope.after_fallback(&self.home, &self.project, &self.inputs, &checked, verify)
        } else {
            let proof = make_proof(receipt, row, &document["summary"]).ok();
            scope.compare_with(
                &self.home,
                &self.queue,
                &self.project,
                Ok(self.inputs.identity.clone()),
                proof.as_ref().map(|proof| Earn {
                    evidence: &self.inputs,
                    proof,
                    sample: self.sample,
                }),
                verify,
            )
        };
        document["warm_tool"] = self.report(row["millis"].clone(), &result);
        printed.stdout = format!("{document:#}\n");
    }

    fn report(&self, cold_ms: Value, result: &ComparisonResult) -> Value {
        serde_json::json!({
            "tool": "dmypy", "target": self.unit.name, "cold_ms": cold_ms, "comparison": result,
        })
    }
}

fn make_proof(receipt: &FileReceipt, unit: &Value, summary: &Value) -> io::Result<Proof> {
    if receipt.is_empty() {
        return Err(io::Error::other(
            "the cold mypy check provided no native evidence",
        ));
    }
    let bytes = serde_json::to_vec(&NativeProof {
        receipt,
        unit,
        summary,
    })
    .map_err(io::Error::other)?;
    if bytes.len() > credit::PROOF_LIMIT {
        return Err(io::Error::other(
            "the native evidence exceeds its size limit",
        ));
    }
    let mut identity = Inputs::default();
    use std::os::unix::ffi::OsStrExt;
    identity.field(std::ffi::OsStr::from_bytes(&receipt.input_identity()?));
    Ok(Proof {
        identity: identity.finish(),
        bytes,
    })
}
