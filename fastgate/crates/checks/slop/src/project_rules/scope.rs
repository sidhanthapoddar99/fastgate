//! Which rules cover a proposed path, without reading the checkout.

use super::folders::children;
use super::template::{Bindings, Pattern, up};
use super::{exceptions, rule_fault};
use fastgate_diag::Diagnostic;
use fastgate_workspace::config::ProjectRules;
use fastgate_workspace::config::build::inspect::{Part, ProjectRule, RuleKind, Template};

/// Show a reason only if exceptions cover every way a rule applies to this path.
pub fn applicable<'a>(
    rules: &'a ProjectRules,
    path: &str,
) -> Result<Vec<(&'a str, Option<&'a str>)>, Vec<Diagnostic>> {
    let mut found = Vec::new();
    for (name, rule) in rules {
        let hits = reasons(rule, path).map_err(|why| rule_fault(name, rule, why))?;
        if let Some(first) = hits.first() {
            let reason = if hits.contains(&None) { None } else { *first };
            found.push((name.as_str(), reason));
        }
    }
    Ok(found)
}

fn reasons<'a>(rule: &'a ProjectRule, path: &str) -> Result<Vec<Option<&'a str>>, String> {
    let mut hits = Vec::new();
    let except = exceptions(rule)?;
    let mut record = |subject: &str, folder: Option<&str>, values: Bindings| {
        let index = except.iter().position(|p| {
            p.matches(subject, &values) || folder.is_some_and(|dir| p.matches(dir, &values))
        });
        hits.push(index.map(|i| rule.except[i].reason.as_str()));
    };
    match &rule.kind {
        RuleKind::Folder { folder, .. } => {
            let pattern = Pattern::path(folder)?;
            for (dir, child) in children(path) {
                if let Some(values) = pattern.bind_folder(dir) {
                    record(child, Some(dir), values);
                }
            }
        }
        RuleKind::ForEach { file, needs, .. } => {
            for parts in std::iter::once(file).chain(needs) {
                let parts = rooted(file, parts);
                let pattern = Pattern::path(&parts)?;
                for candidate in pattern.targets(path) {
                    if let Some(values) = pattern.bind(candidate, &Bindings::new()) {
                        record(candidate, None, values);
                    }
                }
            }
        }
    }
    Ok(hits)
}

/// A sibling of `apps/**/manifest` has the same parent pattern, even for a new path.
fn rooted(file: &Template, need: &Template) -> Template {
    let mut parts = need.clone();
    if let Some(Part::Text(first)) = parts.first_mut()
        && first.starts_with("./")
    {
        first.replace_range(..2, "");
        let mut parent = file.clone();
        up(&mut parent);
        parent.extend(parts);
        return parent;
    }
    parts
}
