//! pytest's own keys.

use super::{Owned, Rules, SuiteTool, WorkerDatabase};
use crate::config::keys::target::TargetDef;
use fastgate_base::env::PYTEST_WORKERS_ENV;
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
    SuiteTool::Pytest {
        split,
        database,
        workers: workers(def).unwrap_or(PytestWorkers::Fixed(0)),
        batch: None,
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
    if SuiteTool::sets_worker_count(def) {
        return Some("fastgate sets the xdist worker count from the database grant");
    }
    None
}

/// The processes that pytest-xdist starts for one pytest, beside that one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PytestWorkers {
    /// So many, and `0` when nothing asks for any.
    Fixed(u32),
    /// As many as [`PYTEST_WORKERS_ENV`] says, and no more than this many.
    Told(u32),
    /// The arguments name them in a way that gives no number, such as `--tx`.
    Open,
}

/// What the arguments of the target say of xdist's workers, or `None` when they say nothing. The
/// project's own settings can add arguments in `addopts`, which nothing here reads.
pub(super) fn workers(def: &TargetDef) -> Option<PytestWorkers> {
    let words = def.args.iter().map(|arg| arg.value.as_str());
    let mut words = words.take_while(|word| *word != "--");
    let (mut asked, mut most) = (None, None);
    while let Some(word) = words.next() {
        let (flag, value) = match word.split_once('=') {
            Some((flag, value)) => (flag, Some(value)),
            None if word.starts_with("-n") => ("-n", Some(&word[2..]).filter(|n| !n.is_empty())),
            None => (word, None),
        };
        let place = match flag {
            "-n" | "--numprocesses" => &mut asked,
            "--maxprocesses" => &mut most,
            "--tx" | "--px" => return Some(PytestWorkers::Open),
            _ => continue,
        };
        let value = value.or_else(|| words.next());
        if value.is_none() || place.replace(value).is_some() {
            return Some(PytestWorkers::Open);
        }
    }
    if asked.is_none() && most.is_none() {
        return None;
    }
    let own = def.env.get(PYTEST_WORKERS_ENV);
    Some(counted(
        asked.flatten(),
        most.flatten(),
        own.map(|own| own.value.as_str()),
    ))
}

/// `asked` is the value of `--numprocesses`, `most` that of `--maxprocesses`, where `0` is no limit,
/// and `own` the project's own [`PYTEST_WORKERS_ENV`].
fn counted(asked: Option<&str>, most: Option<&str>, own: Option<&str>) -> PytestWorkers {
    let Ok(most) = most.map_or(Ok(0), str::parse::<u32>) else {
        return PytestWorkers::Open;
    };
    let most = if most == 0 { u32::MAX } else { most };
    let asked = match (asked, own) {
        (Some("auto" | "logical"), None) => return PytestWorkers::Told(most),
        (Some("auto" | "logical"), own) => own,
        (asked, _) => asked,
    };
    asked
        .map_or(Ok(0), str::parse::<u32>)
        .map_or(PytestWorkers::Open, |n| PytestWorkers::Fixed(n.min(most)))
}

#[cfg(test)]
mod tests {
    use super::{PytestWorkers as W, counted};

    #[test]
    fn the_workers_are_those_that_xdist_starts_for_the_same_words() {
        for (asked, most, own, workers) in [
            (None, None, None, W::Fixed(0)),
            (Some("4"), None, None, W::Fixed(4)),
            (Some("4"), None, Some("9"), W::Fixed(4)),
            (Some("4"), Some("2"), None, W::Fixed(2)),
            (Some("0"), None, None, W::Fixed(0)),
            (Some("auto"), None, None, W::Told(u32::MAX)),
            (Some("logical"), Some("0"), None, W::Told(u32::MAX)),
            (Some("auto"), Some("3"), None, W::Told(3)),
            (Some("auto"), None, Some("6"), W::Fixed(6)),
            (Some("auto"), Some("3"), Some("6"), W::Fixed(3)),
            (Some("auto"), None, Some("many"), W::Open),
            (Some("many"), None, None, W::Open),
            (Some("4"), Some("x"), None, W::Open),
        ] {
            assert_eq!(
                counted(asked, most, own),
                workers,
                "{asked:?} {most:?} {own:?}"
            );
        }
    }
}
