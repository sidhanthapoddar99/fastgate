//! The merge's gate: `fastgate run --exact <commit>` as a child, on the same project in the
//! branch's checkout, and the check of its receipt before its pass counts.

use crate::runview::{kinds, rows};
use crate::selection::step::Step;
use fastgate_base::env::CONFIG_ENV;
use fastgate_merge::GateVerdict;
use serde_json::Value;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// The project the merge was started on, placed in any checkout of the repository.
pub(super) struct Project {
    /// The project file, relative to the repository's top folder, under the name the config was
    /// selected by: a link keeps its own name, so each checkout reads what its own link selects.
    pub(super) file: PathBuf,
    /// The load flags the merge was given, but `--config`, for the gate to read the config alike.
    pub(super) given: Vec<OsString>,
}

impl Project {
    /// The project of `file`, inside the repository whose top folder is `top`. A file outside it
    /// cannot be found in another checkout. Only the folder's links are resolved, never the file's
    /// own, because a link there is how the project selects its config.
    pub(super) fn new(top: &Path, file: &Path, given: Vec<OsString>) -> Result<Self, String> {
        let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        let named = match (file.parent(), file.file_name()) {
            (Some(folder), Some(name)) => real(folder).join(name),
            _ => file.to_owned(),
        };
        let file = named
            .strip_prefix(real(top))
            .map(Path::to_owned)
            .map_err(|_| {
                format!(
                    "the project file {} is outside the repository at {}",
                    file.display(),
                    top.display()
                )
            })?;
        let mut kept = Vec::new();
        let mut words = given.into_iter();
        while let Some(word) = words.next() {
            if word == "--config" {
                words.next();
            } else {
                kept.push(word);
            }
        }
        Ok(Self { file, given: kept })
    }
}

/// What the gate child ended with.
pub(super) struct Gated {
    pub(super) verdict: GateVerdict,
    /// The gate's own document, when it printed one.
    pub(super) document: Option<Value>,
    /// Why a pass was not taken as one.
    pub(super) doubt: Option<String>,
}

/// Runs the gate on `project` in `checkout`, which must be exactly `commit`, and reads its verdict
/// from its exit code and its receipt together. A pass counts only when the receipt says that the
/// whole project was checked on that commit and nothing in it failed.
pub(super) fn run(
    project: &Project,
    checkout: &Path,
    commit: &str,
    interrupted: impl Fn() -> bool,
) -> std::io::Result<Gated> {
    let file = checkout.join(&project.file);
    inside(&file, checkout)?;
    let root = fastgate_workspace::config::root_of(&file).to_owned();
    let mut gate = std::process::Command::new(fastgate_base::own_program::startable()?);
    gate.args(["run", "--json", "--exact", commit, "--config"])
        .arg(&file)
        .args(&project.given)
        .current_dir(&root)
        .env_remove(CONFIG_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::piped());
    let out = fastgate_base::launch::spawn(&mut gate)?.wait_with_output()?;
    let document: Option<Value> = serde_json::from_slice(&out.stdout).ok();
    let mut doubt = None;
    let verdict = match out.status.code() {
        _ if interrupted() => GateVerdict::Interrupted,
        Some(0) => match receipt(document.as_ref(), &root, commit) {
            Ok(()) => GateVerdict::Passed,
            Err(why) => {
                doubt = Some(why);
                GateVerdict::CouldNotRun
            }
        },
        Some(1) => GateVerdict::Failed,
        Some(130) => GateVerdict::Interrupted,
        _ => GateVerdict::CouldNotRun,
    };
    Ok(Gated {
        verdict,
        document,
        doubt,
    })
}

/// Refuses a project file in `checkout` that is, or leads to, a file outside it, because the gate
/// would then check something the commit does not hold.
fn inside(file: &Path, checkout: &Path) -> std::io::Result<()> {
    let (real_file, real_checkout) = (
        std::fs::canonicalize(file)?,
        std::fs::canonicalize(checkout)?,
    );
    if real_file.starts_with(&real_checkout) {
        return Ok(());
    }
    Err(std::io::Error::other(format!(
        "the project file {} leads to {}, outside the checkout {}, so the run would not check what the commit holds",
        file.display(),
        real_file.display(),
        checkout.display()
    )))
}

/// One line from the run's report: each kind of check, its status and its time.
pub(super) fn each_kind(document: &Value) -> String {
    let each = rows(document, "kinds").map(|kind| {
        let name = kind["name"].as_str().unwrap_or("?");
        let status = kind["status"].as_str().unwrap_or("?").replace('_', " ");
        match kind["elapsed_ms"].as_u64() {
            Some(ms) => format!("{name} {status} {:.1} s", ms as f64 / 1000.0),
            None => format!("{name} {status}"),
        }
    });
    each.collect::<Vec<_>>().join(", ")
}

/// The gate's line about the project's packages, when it has one.
pub(super) fn packages(document: &Value) -> Option<&str> {
    document["vulnerabilities"]["line"].as_str()
}

/// The gate's line about the targets that always run and that an earlier pass answered.
pub(super) fn day_old(document: &Value) -> Option<&str> {
    document["always_run_reused"]["line"].as_str()
}

/// The gate's line about the checks that it left out because nobody asked for them.
pub(super) fn not_asked(document: &Value) -> Option<&str> {
    document["only_when_asked"]["line"].as_str()
}

/// The gate's line about a newer fastgate than this one that is installed.
pub(super) fn newer_fastgate(document: &Value) -> Option<&str> {
    document["newer_fastgate"]["line"].as_str()
}

/// The gate's line about the code that no tool looked at.
pub(super) fn no_tool(document: &Value) -> Option<&str> {
    document["without_tool"]["line"].as_str()
}

/// Refuses a receipt unless it is a passing run of the whole project at `root`, at `commit`.
fn receipt(document: Option<&Value>, root: &Path, commit: &str) -> Result<(), String> {
    let doc = document.ok_or("the run printed no report")?;
    let field = |name: &str| doc[name].as_str().unwrap_or_default();
    if field("command") != "run" || doc["narrowed"].is_object() || doc["exit_code"] != 0 {
        return Err("the run's report is not a passing run of the whole project".into());
    }
    if field("exact") != commit {
        return Err(format!(
            "the run's report does not say the checkout was exactly {commit} from its first check to its last"
        ));
    }
    let real = |path: &Path| std::fs::canonicalize(path).ok();
    let gated = real(Path::new(field("root")));
    if gated.is_none() || gated != real(root) {
        return Err(format!(
            "the run checked the project at `{}`, not the one at {}",
            field("root"),
            root.display()
        ));
    }
    every_kind(doc)
}

/// Refuses a report unless it lists every kind of check, each once and in order, and each passed or
/// had nothing to check.
fn every_kind(doc: &Value) -> Result<(), String> {
    let name = |kind: &'_ Value| kind["name"].as_str().unwrap_or("?").to_owned();
    let names: Vec<String> = rows(doc, "kinds").map(name).collect();
    let all = Step::ALL.map(Step::word);
    if names != all {
        return Err(format!(
            "the run's report lists the kinds [{}], not [{}]",
            names.join(", "),
            all.join(", ")
        ));
    }
    match rows(doc, "kinds").find(|kind| !kinds::passes(kind)) {
        Some(kind) => Err(format!(
            "the run's report says that `{}` came to {}",
            name(kind),
            kind["status"]
        )),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// An edit of a passing receipt's kinds.
    type Edit = dyn Fn(&mut Vec<Value>);

    fn passing(root: &Path) -> Value {
        let kinds: Vec<Value> = Step::ALL
            .iter()
            .map(|step| json!({"name": step.word(), "status": "passed"}))
            .collect();
        json!({
            "command": "run", "exit_code": 0, "exact": "c0ffee", "root": root, "kinds": kinds,
        })
    }

    #[test]
    fn a_receipt_counts_only_with_every_kind_once_in_order_and_each_passing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let check = |edit: &Edit| {
            let mut doc = passing(root);
            edit(doc["kinds"].as_array_mut().unwrap());
            receipt(Some(&doc), root, "c0ffee")
        };
        assert_eq!(check(&|_| {}), Ok(()));
        assert_eq!(
            check(&|kinds| kinds[1]["status"] = json!("no_work")),
            Ok(())
        );
        let refused: [&Edit; 6] = [
            &|kinds| drop(kinds.remove(3)),
            &|kinds| kinds.push(kinds[3].clone()),
            &|kinds| kinds.push(json!({"name": "audit", "status": "passed"})),
            &|kinds| kinds.swap(0, 1),
            &|kinds| kinds[2]["status"] = json!("not_run"),
            &|kinds| kinds.clear(),
        ];
        for (index, edit) in refused.into_iter().enumerate() {
            assert!(check(edit).is_err(), "receipt {index} counted");
        }
    }

    #[test]
    fn what_the_gate_reused_or_left_out_is_told() {
        let mut doc = passing(Path::new("/p"));
        assert_eq!(day_old(&doc), None);
        doc["always_run_reused"] = json!({"targets": [], "line": "reused: scan (2h ago)"});
        assert_eq!(day_old(&doc), Some("reused: scan (2h ago)"));
        assert_eq!(not_asked(&doc), None);
        doc["only_when_asked"] = json!({"targets": ["a.slow"], "line": "not run: a.slow"});
        assert_eq!(not_asked(&doc), Some("not run: a.slow"));
        assert_eq!(no_tool(&doc), None);
        doc["without_tool"] = json!({"checks": [], "line": "no tool in the project: lint of a"});
        assert_eq!(no_tool(&doc), Some("no tool in the project: lint of a"));
    }

    #[test]
    fn a_receipt_counts_only_for_the_commit_and_the_project_it_names() {
        let dir = tempfile::tempdir().unwrap();
        let (root, other) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        assert_eq!(receipt(Some(&passing(&root)), &root, "c0ffee"), Ok(()));
        assert!(receipt(Some(&passing(&root)), &root, "decade").is_err());
        assert!(receipt(Some(&passing(&other)), &root, "c0ffee").is_err());
        let mut failed = passing(&root);
        failed["kinds"][0]["status"] = json!("could_not_run");
        assert!(receipt(Some(&failed), &root, "c0ffee").is_err());
        let mut narrowed = passing(&root);
        narrowed["narrowed"] = json!({"by": ["delta"], "line": "not checked: some"});
        assert!(receipt(Some(&narrowed), &root, "c0ffee").is_err());
        let mut unsure = passing(&root);
        unsure.as_object_mut().unwrap().remove("exact");
        assert!(receipt(Some(&unsure), &root, "c0ffee").is_err());
        assert!(receipt(None, &root, "c0ffee").is_err());
    }

    #[test]
    fn the_project_keeps_its_place_in_the_repository_and_drops_its_config_flag() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("tools/app/.fastgate");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("fastgate.yaml"), "").unwrap();
        let given = ["--config", "x.yaml", "--limit", "5m"]
            .map(OsString::from)
            .to_vec();
        let project = Project::new(dir.path(), &nested.join("fastgate.yaml"), given).unwrap();
        assert_eq!(project.file, Path::new("tools/app/.fastgate/fastgate.yaml"));
        assert_eq!(
            project.given,
            ["--limit", "5m"].map(OsString::from).to_vec()
        );
    }
}
