//! The language crates this build registers: the run and lint reach each language only through
//! the hooks it registers here.

use fastgate_lang_cmake::Cmake;
use fastgate_lang_dotnet::Dotnet;
use fastgate_lang_go::Go;
use fastgate_lang_python::Python;
use fastgate_lang_rust::language::Rust;
use fastgate_lang_unity::Unity;
use fastgate_lang_web::Web;
use fastgate_run::language::Languages;

/// The language lint registers, which builds no tests.
static LINT: Rust = Rust::new();

/// The languages a run dispatches to, and the crate that places their build outputs. `go` holds
/// the run's project's shared Go build cache, `python` where its test times are kept, `web` its
/// Jest cache, `cmake` its folder of CMake builds, and `rust` how widely a Rust group build may run.
pub(crate) fn run<'a>(
    go: &'a Go<'a>,
    python: &'a Python<'a>,
    web: &'a Web<'a>,
    cmake: &'a Cmake<'a>,
    rust: &'a Rust<'a>,
) -> Languages<'a> {
    Languages::new()
        .with(rust)
        .with(go)
        .with(python)
        .with(web)
        .with(cmake)
        .with(&Dotnet)
        .with(&Unity)
        .with_builds(rust)
}

/// Registers the lint tools each language owns, once, before any check runs.
pub(crate) fn register_lint() {
    fastgate_lint::language::register(vec![&LINT]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_run::contract::Schedule;
    use fastgate_workspace::config::{Find, LoadOptions, SuiteTool, load};

    /// The config loader refuses a test tool until its language crate has a runner for it, so no
    /// target is accepted that nothing can run.
    #[test]
    fn the_loader_takes_a_suite_exactly_when_its_language_can_run_it() {
        let folder = || unreachable!("no target runs");
        let go = Go::new(&folder, &folder, false);
        let python = Python::new(&folder);
        let web = Web::new(&folder, false);
        let cmake = Cmake::new(&folder);
        let languages = run(&go, &python, &web, &cmake, &LINT);
        for tool in SuiteTool::NAMES {
            let dir = tempfile::tempdir().expect("project folder");
            let file = dir.path().join("fastgate.toml");
            fastgate_workspace::config::migrate::write_test_project(&file, format!("[boundary.fixture]\npaths = ['**']\n[target.t]\nboundary = 'fixture'\nrunner = \"{tool}\"\n")).expect("config");
            match load(&LoadOptions::files_only(Find::File(file))) {
                Ok(loaded) => {
                    let run = &loaded.config.runs["t"];
                    let language = languages.of(run).expect("a language of its own");
                    let runner = language.runner(run, Schedule::Full);
                    assert!(runner.is_some(), "{tool} loads and nothing runs it");
                }
                Err(faults) => {
                    let codes: Vec<_> = faults.iter().map(|fault| fault.code.id).collect();
                    assert_eq!(codes, ["FG2040"], "{tool}");
                }
            }
        }
    }
}
