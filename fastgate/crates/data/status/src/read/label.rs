//! The target a queue lease names, as a person reads it.
//!
//! fastgate's runs label a lease `run:target:<name>`, with `:rust`, `:go` or a test tool's name
//! after it when that is the target's runner, `run:targets` for several targets, `run:kinds`
//! for a run with other kinds of check and `run:outputs` for a claim on a run's outputs. A label of
//! any other form, such as `gate` of an older fastgate, is shown as it is, so a form this does not
//! know is never renamed into something it is not.

use fastgate_base::progress::Target;
use fastgate_workspace::config::SuiteTool;

const SEVERAL: [&str; 2] = ["run:targets", "run:kinds"];

/// What a queue label names.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Named {
    /// The target as the views show it.
    pub shown: String,
    /// The target of a run of one target, whose usual time the store keeps.
    pub timed: Option<String>,
}

pub(crate) fn named(label: &str) -> Named {
    let target = label.strip_prefix("run:target:").map(without_runner);
    let shown = match (label, target) {
        (several, _) if SEVERAL.contains(&several) => "several checks",
        ("run:outputs", _) => "outputs of a run",
        (_, Some(target)) if !target.is_empty() => {
            return Named {
                shown: target.to_owned(),
                timed: Some(target.to_owned()),
            };
        }
        _ => label,
    };
    Named {
        shown: shown.to_owned(),
        timed: None,
    }
}

/// The name of a run that holds a lease. One of several targets that says which they are has
/// their number.
pub(crate) fn of_run(label: &str, targets: Option<&[Target]>) -> Named {
    let mut named = named(label);
    if let Some(targets) = targets.filter(|_| SEVERAL.contains(&label)) {
        named.shown = format!("{} checks", targets.len());
    }
    named
}

fn without_runner(target: &str) -> &str {
    match target.rsplit_once(':') {
        Some((name, "rust" | "go")) => name,
        Some((name, runner)) if SuiteTool::NAMES.contains(&runner) => name,
        _ => target,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(label: &str) -> (String, Option<String>) {
        let n = named(label);
        (n.shown, n.timed)
    }

    #[test]
    fn a_run_of_one_target_shows_its_target_and_takes_its_usual_time() {
        for label in [
            "run:target:api",
            "run:target:api:rust",
            "run:target:api:go",
            "run:target:api:pytest",
        ] {
            assert_eq!(shown(label), ("api".into(), Some("api".into())), "{label}");
        }
    }

    #[test]
    fn several_targets_and_a_claim_on_outputs_take_no_usual_time() {
        assert_eq!(shown("run:targets"), ("several checks".into(), None));
        assert_eq!(shown("run:outputs"), ("outputs of a run".into(), None));
    }

    #[test]
    fn a_run_that_says_its_targets_has_their_number() {
        let target = |name: &str| Target {
            name: name.into(),
            state: fastgate_base::progress::State::Queued,
            started_ms: None,
            ended_ms: None,
            filter: None,
            usual_ms: None,
            tests: None,
            waits: None,
            needs: Vec::new(),
            rung: None,
            late: Vec::new(),
        };
        let two = [target("api"), target("web")];
        let shown = |label: &str, targets| of_run(label, targets).shown;
        assert_eq!(shown("run:targets", Some(&two)), "2 checks");
        assert_eq!(shown("run:targets", None), "several checks");
        assert_eq!(shown("run:target:api", Some(&two[..1])), "api");
    }

    #[test]
    fn a_label_of_another_form_is_shown_as_it_is() {
        for label in ["typecheck", "lint", "run:something-new:x", "run:target:"] {
            assert_eq!(shown(label), (label.to_owned(), None), "{label}");
        }
    }
}
