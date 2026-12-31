//! The check of one project by the project's rules and this machine's settings, for the command, a
//! run and a gate, so all three give the same answer.

use super::{fault, text};
use crate::frame::spec::Failure;
use crate::runview::project_id_of;
use fastgate_base::time::now_ms;
use fastgate_store::{Home, ProjectId};
use fastgate_vulnerabilities::{About, Accept, Every, Language, Policy, Report, Severity, Verdict};
use fastgate_workspace::config::keys::vulnerabilities::GlobalVulnerabilitiesSection;
use fastgate_workspace::config::{Loaded, Vulnerabilities, load_global};
use fastgate_workspace::git::Repo;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// What a check needs, without the config it came from.
#[derive(Debug, Clone)]
pub(crate) struct Project {
    home: Home,
    root: PathBuf,
    /// The ID the project gives itself.
    id: Option<String>,
    /// The ID a run or a gate already worked out, so the check asks git nothing more.
    known: Option<String>,
    rules: Vulnerabilities,
}

/// What a run and a gate say of the check.
#[derive(Debug, Clone)]
pub(crate) struct Judged {
    verdict: Verdict,
    /// The project has a rule, so an unknown answer stops its gate.
    ruled: bool,
    /// The one line a person or an agent reads, when there is something to say.
    pub(crate) line: Option<String>,
    /// The short form for a document. The command's own document has every finding.
    pub(crate) document: Value,
}

impl Project {
    pub(crate) fn of(home: &Home, loaded: &Loaded, known: Option<&ProjectId>) -> Self {
        Self {
            home: home.clone(),
            root: loaded.root.clone(),
            id: loaded.config.project_id.clone(),
            known: known.map(|id| id.as_str().to_owned()),
            rules: loaded.config.vulnerabilities.clone(),
        }
    }

    /// Checks the project's lockfiles and CI files and judges what they show. `files` are the project's files
    /// when the caller knows them.
    pub(super) fn report(&self, files: Option<&[String]>) -> Result<Report, Failure> {
        let machine = machine(&self.home)?;
        let policy = self.policy(Every(machine.refresh_days));
        if !machine.enabled {
            return Ok(Report::nothing(
                &policy,
                About::Off,
                "this machine checks no project".to_owned(),
                "write `vulnerabilities: { enabled: true }` in `~/.fastgate/fastgate.yaml`"
                    .to_owned(),
            ));
        }
        let repo = match Repo::open_kept(&self.root) {
            Ok(repo) => repo,
            // Only git says which lockfiles are the project's and which are someone else's, such
            // as those in an installed package's folder.
            Err(error) if error.code.id == fastgate_diag::codes::git::NOT_A_REPO.id => {
                return Ok(Report::nothing(
                    &policy,
                    About::Everything,
                    "the project is not in a git checkout, which says what its lockfiles are"
                        .to_owned(),
                    "check it in a git checkout".to_owned(),
                ));
            }
            Err(error) => return Err(error.into()),
        };
        let listed;
        let files = match files {
            Some(files) => files,
            None => {
                // A run and a gate listed the checkout already. A lockfile that came since is in
                // the next one's answer.
                listed = repo.first_candidates()?;
                &listed
            }
        };
        let excluded = |path: &str| self.rules.excludes(path);
        let checked = fastgate_vulnerabilities::check(&self.home, &self.root, files, excluded);
        let (checked, now) = (checked.map_err(fault)?, now_ms());
        let name = || {
            if let Some(known) = &self.known {
                return Some(known.clone());
            }
            let id = project_id_of(self.id.as_deref(), || Ok(repo.common_dir()?)).ok()?;
            Some(id.as_str().to_owned())
        };
        fastgate_vulnerabilities::note(&self.home, &self.root, name, &checked, &policy, now);
        Ok(Report::new(checked, &policy, now))
    }

    /// The same for a run or a gate, which has its own answer to give: whatever fails here is an
    /// unknown answer.
    pub(crate) fn judge(&self, files: Option<&[String]>) -> Judged {
        let report = self.report(files).unwrap_or_else(|failure| {
            let why = failure.0.first().map(|fault| fault.cause.clone());
            Report::nothing(
                &self.policy(Every(1)),
                About::Everything,
                why.unwrap_or_else(|| "the check failed".to_owned()),
                "`fastgate vulnerabilities` says more".to_owned(),
            )
        });
        let line = text::line(&report);
        let counts: serde_json::Map<String, Value> = (report.counts().into_iter())
            .map(|(severity, n)| (text::word(severity).to_owned(), json!(n)))
            .collect();
        let loose: Vec<String> = (report.loose().iter())
            .map(|(name, version)| format!("{name} {version}"))
            .collect();
        let document = json!({
            "verdict": report.verdict,
            "fail_on": report.fail_on,
            "findings": counts,
            "unknown": report.unknown.len(),
            "loose": loose,
            "not_looked_at": report.unread.words(),
            "line": line,
        });
        Judged::new(report.verdict, report.fail_on.is_some(), line, document)
    }

    fn policy(&self, every: Every) -> Policy {
        let accept = self.rules.accept.iter().map(|accept| Accept {
            id: accept.id.clone(),
            package: accept.package.clone(),
            reason: accept.reason.clone(),
            until: accept.until.clone(),
            over: accept.over,
        });
        Policy {
            fail_on: self.rules.fail_on.severity().and_then(Severity::named),
            development: self.rules.development,
            accept: accept.collect(),
            every,
        }
    }
}

impl Judged {
    pub(crate) fn new(
        verdict: Verdict,
        ruled: bool,
        line: Option<String>,
        document: Value,
    ) -> Self {
        Self {
            verdict,
            ruled,
            line,
            document,
        }
    }

    /// A gate's exit with this answer: it can only make it worse. A finding the project calls red
    /// is a failure, and with such a rule an unknown answer is a check that could not run.
    pub(crate) fn exit(&self, own: u8) -> u8 {
        match (self.verdict, own) {
            (Verdict::Red, 0 | 3) => 1,
            (Verdict::Unknown, 0) if self.ruled => 3,
            _ => own,
        }
    }
}

/// This machine's settings.
pub(super) fn machine(home: &Home) -> Result<GlobalVulnerabilitiesSection, Failure> {
    let loaded = load_global(home.root()).map_err(Failure)?;
    Ok(loaded.global.vulnerabilities)
}

/// The lists that the files need in the whole checkout around `folder`, or none where there is no
/// checkout.
pub(super) fn languages(folder: &Path) -> Vec<Language> {
    let top = Repo::open(folder).and_then(|repo| Repo::open(&repo.top));
    let files = top.and_then(|repo| repo.file_candidates());
    fastgate_vulnerabilities::languages(&files.unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_check_makes_a_gates_exit_worse_and_never_better() {
        let judged = |verdict, ruled| Judged {
            verdict,
            ruled,
            line: None,
            document: Value::Null,
        };
        let exits = |judged: Judged| [0, 1, 3, 130].map(|own| judged.exit(own));
        assert_eq!(exits(judged(Verdict::Passed, true)), [0, 1, 3, 130]);
        assert_eq!(exits(judged(Verdict::Red, true)), [1, 1, 1, 130]);
        assert_eq!(exits(judged(Verdict::Unknown, true)), [3, 1, 3, 130]);
        assert_eq!(exits(judged(Verdict::Unknown, false)), [0, 1, 3, 130]);
    }
}
