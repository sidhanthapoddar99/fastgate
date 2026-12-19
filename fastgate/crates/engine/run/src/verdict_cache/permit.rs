//! Whether a target may reuse a pass, and the reasons that say why not.

use super::reach::SESSION_NAMES;
use fastgate_diag::{Code, codes::run::PROJECT_DRIVER};
use fastgate_workspace::config::SuiteTool;
use fastgate_workspace::config::{Config, Loaded, RunKind, keys::target::CacheInputs};

pub(super) struct Reason {
    pub(super) why: String,
    pub(super) code: Option<&'static Code>,
}

impl From<&str> for Reason {
    fn from(why: &str) -> Self {
        Self {
            why: why.into(),
            code: None,
        }
    }
}

const ALWAYS_RUNS: &str = "the target sets `cache-inputs = \"never\"`, so it always runs";

/// Why `target` may reuse no pass in a run that reuses passes, or `None` when it may. Every runner asks here
/// and nowhere else.
pub(super) fn refusal(loaded: &Loaded, target: &str) -> Option<Reason> {
    let Some(run) = loaded.config.runs.get(target) else {
        return Some("the config has no such target".into());
    };
    if matches!(run.kind, RunKind::Parts(_)) {
        return Some("each part keeps its own pass".into());
    }
    let mut reasons = Vec::new();
    if loaded
        .project
        .target
        .get(target)
        .is_some_and(|target| target.value.cache_inputs == CacheInputs::Never)
    {
        reasons.push(ALWAYS_RUNS);
    }
    if matches!(&run.kind, RunKind::Rust(rust) if !rust.case_wrap.is_empty()) {
        reasons.push("the target sets `case-wrap`, whose external state is outside the pass key");
    }
    if reads_external(&loaded.config, target) {
        reasons.push("the target reads an external tree outside the pass key");
    }
    if SESSION_NAMES
        .iter()
        .any(|name| std::env::var_os(name).is_some())
    {
        reasons.push("the run is inside a database session, whose state is outside the pass key");
    }
    let driver = matches!(&run.kind, RunKind::Suite(suite)
        if matches!(suite.tool, SuiteTool::Vitest {..} | SuiteTool::Jest | SuiteTool::Bun{..}) && suite.driver().is_some());
    let code = driver.then_some(&PROJECT_DRIVER);
    let message;
    if let Some(code) = code {
        message = format!("{} · {}. {}", code.id, code.title, code.explain);
        reasons.push(&message);
    }
    if !reasons.is_empty() {
        reasons.push(
            "commands and their scripts were not inspected because the target already runs fresh",
        );
    }
    (!reasons.is_empty()).then(|| Reason {
        why: reasons.join("\n"),
        code,
    })
}

/// Whether a tree outside the checkout names the target, or a `parts` target that runs it.
pub(super) fn reads_external(config: &Config, target: &str) -> bool {
    let mut readers = config.external.iter().flat_map(|tree| &tree.targets);
    readers.any(|by| config.execution_names(by).any(|name| name == target))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::config::{Find, LoadOptions, load};

    const COMMAND: &str = "runner = \"command\"\ncommand = [\"true\"]\n";

    /// A config whose target `t` holds `body`, with `rest` after it.
    fn loaded(body: &str, rest: &str) -> Loaded {
        let dir = tempfile::tempdir().unwrap();
        for folder in [".git", "models"] {
            std::fs::create_dir(dir.path().join(folder)).unwrap();
        }
        let text = format!(
            "[boundary.suite]\npaths = ['**']\n[target.t]\nboundary = 'suite'\n{body}{rest}"
        );
        fastgate_workspace::config::migrate::write_test_project(
            dir.path().join("fastgate.toml"),
            text,
        )
        .unwrap();
        load(&LoadOptions::files_only(Find::Upward(dir.path().into()))).unwrap()
    }

    fn why(body: &str, rest: &str) -> Option<String> {
        refusal(&loaded(body, rest), "t").map(|reason| reason.why)
    }

    #[test]
    fn every_runner_may_reuse_a_pass_whatever_stands_around_it() {
        let step = "[step.s]\ncommand = [\"make\"]\ninputs = [\"a\"]\n";
        for (body, rest) in [
            (COMMAND.to_owned(), ""),
            (format!("{COMMAND}junit = true\n"), ""),
            (format!("{COMMAND}wrap = [\"env\"]\n"), ""),
            (format!("{COMMAND}needs = [\"s\"]\n"), step),
            (format!("{COMMAND}path-independent = false\n"), ""),
            ("runner = \"go\"\npackages = [\"./...\"]\n".into(), ""),
            (
                "runner = \"command\"\nper-file = { command = [\"sh\", \"{file}\"], files = [\"a/*\"] }\n".into(),
                "",
            ),
        ] {
            for inputs in ["", "cache-inputs = \"declared\"\n"] {
                assert_eq!(why(&format!("{body}{inputs}"), rest), None, "{body}{inputs}");
            }
        }
    }

    #[test]
    fn a_target_that_reaches_outside_its_key_always_runs() {
        let external = "[external.m]\nroot = \"models\"\ntargets = [\"t\"]\n";
        let rust = "runner = \"rust\"\npackages = [\"a\"]\n";
        for (body, rest, part) in [
            (
                format!("{COMMAND}cache-inputs = \"never\"\n"),
                "",
                "\"never\"",
            ),
            (COMMAND.to_owned(), external, "external tree"),
            (format!("{rust}case-wrap = [\"env\"]\n"), "", "`case-wrap`"),
        ] {
            let why = why(&body, rest).unwrap_or_default();
            assert!(why.contains(part), "{body}: {why:?}");
        }
    }

    #[test]
    fn a_declared_database_keeps_no_target_from_its_pass() {
        let database = "[database.main]\nimage = \"postgres:17\"\nschemas = [\"test_d\"]\ninputs = [\"m.sql\"]\nbuild-template = [\"true\"]\n";
        let rust = "runner = \"rust\"\npackages = [\"a\"]\n";
        for body in [
            COMMAND.to_owned(),
            rust.to_owned(),
            format!("{rust}wrap = [\"env\"]\n"),
            format!("{rust}database = \"main\"\n"),
        ] {
            assert_eq!(why(&body, database), None, "{body}");
        }
    }
}
