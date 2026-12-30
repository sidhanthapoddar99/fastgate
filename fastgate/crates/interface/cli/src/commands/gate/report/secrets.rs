//! A gate keeps counts and a line. The command alone lists fingerprints.

use super::Judged;
use fastgate_secrets::{Base, Verdict, kept};
use fastgate_store::{Home, ProjectId};
use fastgate_vulnerabilities::Verdict as Gate;
use fastgate_workspace::config::{Level, Loaded};
use serde_json::json;

pub(super) fn judge(home: &Home, project: &ProjectId, loaded: &Loaded) -> Judged {
    let base = Base::Landing(loaded.config.merge.into.as_deref());
    let report = fastgate_secrets::check(&loaded.root, &loaded.config.secrets, base);
    let now = fastgate_base::time::now_ms();
    kept::note(home, &loaded.root, project.as_str(), &report, now);
    let line = crate::commands::secrets::line(&report);
    let document = json!({
        "verdict": report.verdict,
        "level": report.level,
        "sure": report.sure,
        "findings": report.findings.len(),
        "accepted": report.accepted.len(),
        "less_sure": report.less_sure.len(),
        "excluded": report.excluded,
        "binary": report.binary.len(),
        "large": report.large.len(),
        "left_out": report.left_out.len(),
        "closed": report.closed.len(),
        "unknown": report.unknown.is_some(),
        "line": line,
    });
    let verdict = match report.verdict {
        Verdict::Passed => Gate::Passed,
        Verdict::Red => Gate::Red,
        Verdict::Unknown => Gate::Unknown,
    };
    Judged::new(verdict, report.level == Level::Fail, Some(line), document)
}
