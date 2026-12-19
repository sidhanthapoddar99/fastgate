//! The merge's gate: `fastgate gate --all --exact <commit>` as a child, on the same project in the
//! branch's checkout, and the check of its receipt before its pass counts.

use fastgate_base::env::CONFIG_ENV;
use fastgate_merge::GateVerdict;
use serde_json::Value;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// The project the merge was started on, placed in any checkout of the repository.
pub(super) struct Project {
    /// The project file, relative to the repository's top folder.
    pub(super) file: PathBuf,
    /// The load flags the merge was given, but `--config`, for the gate to read the config alike.
    pub(super) given: Vec<OsString>,
}

impl Project {
    /// The project of `file`, inside the repository whose top folder is `top`. A file outside it
    /// cannot be found in another checkout.
    pub(super) fn new(top: &Path, file: &Path, given: Vec<OsString>) -> Result<Self, String> {
        let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        let file = real(file)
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
/// from its exit code and its receipt together. A pass counts only when the receipt says the
/// whole ladder ran on that commit, in that project, and nothing in it failed.
pub(super) fn run(
    project: &Project,
    checkout: &Path,
    commit: &str,
    interrupted: impl Fn() -> bool,
) -> std::io::Result<Gated> {
    let file = checkout.join(&project.file);
    let root = file.parent().unwrap_or(checkout).to_owned();
    let mut gate = std::process::Command::new(std::env::current_exe()?);
    gate.args(["gate", "--all", "--json", "--exact", commit, "--config"])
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

/// One line from the gate's report: each rung, its status and its time.
pub(super) fn rungs(document: &Value) -> String {
    let rungs = document["rungs"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let each: Vec<String> = rungs
        .iter()
        .map(|rung| {
            let name = rung["name"].as_str().unwrap_or("?");
            let status = rung["status"].as_str().unwrap_or("?");
            match rung["elapsed_ms"].as_u64() {
                Some(ms) => format!("{name} {status} {:.1} s", ms as f64 / 1000.0),
                None => format!("{name} {status}"),
            }
        })
        .collect();
    each.join(", ")
}

/// Refuses a receipt unless it is a passing `gate --all` of `commit` in the project at `root`.
fn receipt(document: Option<&Value>, root: &Path, commit: &str) -> Result<(), String> {
    let doc = document.ok_or("the gate printed no report")?;
    let field = |name: &str| doc[name].as_str().unwrap_or_default();
    if field("command") != "gate" || field("mode") != "all" || doc["exit_code"] != 0 {
        return Err("the gate's report is not a passing `gate --all`".into());
    }
    if field("exact") != commit {
        return Err(format!(
            "the gate's report does not say the checkout was exactly {commit} from its first rung to its last"
        ));
    }
    let real = |path: &Path| std::fs::canonicalize(path).ok();
    let gated = real(Path::new(field("root")));
    if gated.is_none() || gated != real(root) {
        return Err(format!(
            "the gate checked the project at `{}`, not the one at {}",
            field("root"),
            root.display()
        ));
    }
    let rungs = doc["rungs"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let bad = rungs.iter().find(|rung| {
        !matches!(
            rung["status"].as_str(),
            Some("passed" | "no-work" | "not-run")
        )
    });
    match (rungs.len(), bad) {
        (0, _) => Err("the gate's report lists no rungs".into()),
        (_, Some(rung)) => Err(format!(
            "the gate's report says rung `{}` is {}",
            rung["name"].as_str().unwrap_or("?"),
            rung["status"]
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn passing(root: &Path) -> Value {
        json!({
            "command": "gate", "mode": "all", "exit_code": 0, "exact": "c0ffee",
            "root": root, "rungs": [{"name": "test", "status": "passed"}],
        })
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
        failed["rungs"][0]["status"] = json!("could-not-run");
        assert!(receipt(Some(&failed), &root, "c0ffee").is_err());
        let mut unsure = passing(&root);
        unsure.as_object_mut().unwrap().remove("exact");
        assert!(receipt(Some(&unsure), &root, "c0ffee").is_err());
        assert!(receipt(None, &root, "c0ffee").is_err());
    }

    #[test]
    fn the_project_keeps_its_place_in_the_repository_and_drops_its_config_flag() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("tools/app");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("fastgate.toml"), "").unwrap();
        let given = ["--config", "x.toml", "--tier", "fast"]
            .map(OsString::from)
            .to_vec();
        let project = Project::new(dir.path(), &nested.join("fastgate.toml"), given).unwrap();
        assert_eq!(project.file, Path::new("tools/app/fastgate.toml"));
        assert_eq!(
            project.given,
            ["--tier", "fast"].map(OsString::from).to_vec()
        );
    }
}
