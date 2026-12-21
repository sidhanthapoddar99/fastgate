//! pytest's own keys.

use super::{Owned, Rules, SuiteTool, WorkerDatabase};
use crate::config::keys::target::TargetDef;
use fastgate_diag::{Diagnostic, codes};

pub(super) const RULES: Rules = Rules {
    keys: &[
        "cwd",
        "paths",
        "args",
        "executable",
        "split",
        "database",
        "worker-urls-env",
    ],
    owned: &[
        Owned {
            flags: &["--basetemp"],
            why: "every pytest process needs a temporary folder of its own, on a short path",
        },
        Owned {
            flags: &["--collect-only", "--co", "--collectonly"],
            why: "a run that only lists its tests proves nothing",
        },
    ],
};

pub(super) fn tool(def: &TargetDef, faults: &mut Vec<Diagnostic>) -> SuiteTool {
    let split = def.split.as_ref().is_none_or(|split| split.value);
    let database = match (&def.database, &def.worker_urls_env) {
        (None, None) => None,
        (Some(key), None) | (None, Some(key)) => {
            faults.push(key.diagnostic(
                &codes::config::BAD_VALUE,
                "pytest needs both database and worker-urls-env",
            ));
            None
        }
        (Some(db), Some(urls)) => {
            if let Some(why) = invalid(def, split, &urls.value) {
                faults.push(urls.diagnostic(&codes::config::BAD_VALUE, why));
            }
            Some(WorkerDatabase {
                name: db.value.clone(),
                urls_env: urls.value.clone(),
            })
        }
    };
    let batch =
        if !split && let Some(binding) = def.resources.as_ref().and_then(|list| list.first()) {
            let width = batch_width(def).and_then(std::num::NonZeroU32::new);
            if width.is_none() {
                faults.push(binding.diagnostic(
                    &codes::config::BAD_VALUE,
                    "count the pytest controller and use at most one fixed local worker count",
                ));
            }
            width
        } else {
            None
        };
    SuiteTool::Pytest {
        split,
        database,
        batch,
    }
}

fn invalid(def: &TargetDef, split: bool, name: &str) -> Option<&'static str> {
    if split {
        return Some("use split = false for an isolated pytest controller");
    }
    if !fastgate_base::env::worker_urls_name(name)
        || def.env.keys().any(|k| k.eq_ignore_ascii_case(name))
    {
        return Some(
            "worker-urls-env must name a free, portable variable outside tool, libpq and fastgate settings",
        );
    }
    if def.args.iter().any(|a| {
        let arg = a.value.as_str();
        arg.starts_with("-n")
            || ["--numprocesses", "--tx", "--px", "--maxprocesses"]
                .iter()
                .any(|flag| super::is_flag(arg, flag))
    }) {
        return Some("fastgate sets the xdist worker count from the database grant");
    }
    None
}

/// Width including the controller. A fixed batch has one controller and one copy per local worker.
/// Other ways to choose a worker count cannot prove that mapping.
fn batch_width(def: &TargetDef) -> Option<u32> {
    let mut count = None;
    let mut words = def.args.iter().map(|arg| arg.value.as_str());
    while let Some(word) = words.next() {
        if word == "--" {
            break;
        }
        let value = if matches!(word, "-n" | "--numprocesses") {
            words.next()?
        } else if let Some(value) = word.strip_prefix("--numprocesses=") {
            value
        } else if let Some(value) = word.strip_prefix("-n") {
            value.strip_prefix('=').unwrap_or(value)
        } else if ["--tx", "--px", "--maxprocesses"]
            .iter()
            .any(|f| super::is_flag(word, f))
        {
            return None;
        } else {
            continue;
        };
        if count.replace(value.parse().ok()?).is_some() {
            return None;
        }
    }
    count.unwrap_or(0u32).checked_add(1)
}
