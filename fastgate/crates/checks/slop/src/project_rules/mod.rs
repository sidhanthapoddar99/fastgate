//! Check the project's rules against its current paths and data files.

mod data;
mod files;
mod folders;
mod report;
mod scope;
mod template;
#[cfg(test)]
mod tests;

use fastgate_diag::{Diagnostic, codes};
use fastgate_workspace::config::ProjectRules;
use fastgate_workspace::config::build::inspect::{ProjectRule, RuleKind};
use fastgate_workspace::git::Repo;
use files::{Data, Paths};
pub use report::{Counts, Finding, Report, Unread};
pub use scope::applicable;
use std::collections::BTreeMap;
use template::Pattern;

struct Check<'a> {
    counts: Counts,
    rule: &'a ProjectRule,
    paths: &'a Paths,
    except: Vec<(Pattern<'a>, bool)>,
    unread: BTreeMap<String, Unread>,
    out: &'a mut Report,
}

/// Run every rule against the same inventory. Each data file is read at most once.
pub fn check(repo: &Repo, rules: &ProjectRules) -> Result<Report, Vec<Diagnostic>> {
    let mut report = Report::default();
    if rules.is_empty() {
        return Ok(report);
    }
    let (paths, mut data) = files::load(repo).map_err(|fault| vec![*fault])?;
    for (name, rule) in rules {
        let except = exceptions(rule).map_err(|why| rule_fault(name, rule, why))?;
        let mut check = Check {
            counts: Counts {
                rule: name.to_owned(),
                ..Counts::default()
            },
            rule,
            paths: &paths,
            except: except.into_iter().map(|p| (p, false)).collect(),
            unread: BTreeMap::new(),
            out: &mut report,
        };
        check
            .run(&mut data)
            .map_err(|why| rule_fault(name, rule, why))?;
        check.finish();
    }
    Ok(report)
}

impl Check<'_> {
    fn run(&mut self, data: &mut Data) -> Result<(), String> {
        let rule = self.rule;
        match &rule.kind {
            RuleKind::Folder { folder, contents } => {
                folders::check(self, Pattern::path(folder)?, contents)?;
            }
            RuleKind::ForEach {
                file,
                value,
                reads,
                needs,
            } => data::ForEach {
                file: Pattern::path(file)?,
                key: value,
                reads: (!reads.is_empty())
                    .then(|| Pattern::value(reads))
                    .transpose()?,
                needs: needs.iter().map(Pattern::path).collect::<Result<_, _>>()?,
            }
            .check(data, self),
        }
        Ok(())
    }
}

fn exceptions(rule: &ProjectRule) -> Result<Vec<Pattern<'_>>, String> {
    rule.except.iter().map(|e| Pattern::path(&e.path)).collect()
}

fn rule_fault(name: &str, rule: &ProjectRule, why: String) -> Vec<Diagnostic> {
    let why = format!("cannot prepare project rule `{name}`: {why}");
    vec![Diagnostic::error(&codes::config::BAD_VALUE, why).at(rule.at.clone())]
}
