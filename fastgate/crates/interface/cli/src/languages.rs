//! The language crates this build registers: the run and lint reach each language only through
//! the hooks it registers here.

use fastgate_lang_cmake::Cmake;
use fastgate_lang_dotnet::Dotnet;
use fastgate_lang_go::Go;
use fastgate_lang_python::Python;
use fastgate_lang_rust::jobs::Funding;
use fastgate_lang_rust::language::Rust;
use fastgate_lang_web::Web;
use fastgate_queue::Lease;
use fastgate_run::language::Languages;
use fastgate_run::placement::Placement;
use fastgate_store::{CacheShare, Home, ProjectId};
use fastgate_workspace::config::Loaded;

/// One invocation per CLI process, including the look before admission.
static FLAGS: std::sync::LazyLock<fastgate_run::session::GoFlags> =
    std::sync::LazyLock::new(Default::default);

/// The private report holds compact JSON records. A newline inside a value
/// is escaped by JSON, so each literal newline ends a record.
pub(crate) fn answers() -> Vec<u8> {
    let records = [
        fastgate_lang_rust::cargo::answers(),
        FLAGS.answers(),
        fastgate_workspace::git::ignore::answers(),
    ];
    let told = records.iter().rposition(|record| !record.is_empty());
    records[..told.map_or(0, |last| last + 1)].join(&b'\n')
}

pub(crate) fn receive(answers: &[u8]) {
    let mut records = answers.splitn(3, |byte| *byte == b'\n');
    let mut next = || records.next().unwrap_or_default();
    fastgate_lang_rust::cargo::receive(next());
    FLAGS.receive(next());
    fastgate_workspace::git::ignore::receive(next());
}

/// The language lint registers, which builds no tests.
static LINT: Rust = Rust::new();

/// Only a worker starts targets. These settings control how they run, and no pass key reads them.
pub(crate) struct Running<'a> {
    pub(crate) shared: Option<&'a fastgate_link::events::Endpoint>,
    pub(crate) fresh: bool,
    pub(crate) only_go_source: bool,
    pub(crate) funding: Option<Funding>,
    pub(crate) lease: &'a Lease,
    /// Shows what a service waits for.
    pub(crate) teller: Option<std::sync::Arc<crate::commands::resources::Teller<'a>>>,
}

/// Give a lookup or worker the same languages. They borrow the lazy cache folders for the
/// duration of `use_languages`, so a lookup opens only the folders it needs.
pub(crate) fn of_project<T>(
    project: (&Loaded, &Home, &ProjectId),
    running: Option<Running<'_>>,
    use_languages: impl FnOnce(&Languages<'_>) -> T,
) -> T {
    of_project_placed(project, running, None, use_languages)
}

/// [`of_project`] with a settled Rust build-folder `placement`, when the run already knows it.
pub(crate) fn of_project_placed<T>(
    (loaded, home, project): (&Loaded, &Home, &ProjectId),
    running: Option<Running<'_>>,
    placement: Option<Placement>,
    use_languages: impl FnOnce(&Languages<'_>) -> T,
) -> T {
    let fresh = running.as_ref().is_some_and(|run| run.fresh);
    let only_go_source = running.as_ref().is_some_and(|run| run.only_go_source);
    let lease = running.as_ref().map(|run| run.lease);
    let shared = running.as_ref().and_then(|r| r.shared);
    let teller = running.as_ref().and_then(|r| r.teller.clone());
    let funding = running.and_then(|run| run.funding);

    let folder = |share| home.cache_dir(share, project).map(|(path, _)| path);
    let go_cache = || folder(CacheShare::Go);
    let go_temp = || {
        let (path, legacy) = home.go_temp(project)?;
        if let Some(legacy) = legacy {
            fastgate_lang_go::cache::temp::sweep(&legacy);
        }
        Ok(path)
    };
    let go = Go::new(&go_cache, &go_temp, fresh)
        .over_change(only_go_source)
        .with_config(&loaded.config);
    let cmake_builds = || folder(CacheShare::Cmake);
    let cmake = Cmake::new(&cmake_builds);
    let jest_cache = || folder(CacheShare::Jest);
    let web = Web::new(&jest_cache, fresh);
    let notes = || folder(CacheShare::Builds);
    let slots = |ctx: &fastgate_run::contract::RunCtx<'_>| {
        let group = ctx.whole_target();
        let note = fastgate_lang_rust::builds::notes::SlotNote::new(&notes()?, loaded, group);
        let Some((_, end)) = note.active(fastgate_base::time::now_ms()) else {
            return Ok(Some(note));
        };
        let end = fastgate_analytics::local_time::minute(end as i64)?;
        ctx.launcher.note(&format!(
            "{group} runs without extra tests until {end} because tests failed or the run hit its memory limit beside them. See `fastgate why {group}`."
        ));
        Ok(None)
    };
    let extra = |group: &str| {
        if let Some(lease) = lease {
            crate::commands::open_ends::extra(home, project, lease.run(), group);
        }
    };
    let rust = Rust::with_funding(funding)
        .with_notes(&notes, &slots, &extra)
        .with_placement(placement);
    let pytest = || folder(CacheShare::Pytest);
    let python = Python::new(&pytest);
    let mut languages = run(&go, &python, &web, &cmake, &rust);
    let grant = crate::commands::resources::Grant::new(loaded, home, project, lease)
        .with_shared(shared)
        .telling(teller);
    if !loaded.project.resource.is_empty() {
        languages = languages.with_resources(loaded, &grant);
    }
    languages = languages.under(lease.map(|lease| lease.run().as_str().to_owned()));
    languages.go_flags = FLAGS.clone();
    use_languages(&languages)
}

/// The memory one process of the target's tests is charged, or 0 for a runner whose processes have
/// no known size.
pub(crate) fn case_bytes(target: &fastgate_workspace::config::Run) -> u64 {
    known(|languages| languages.case_memory(target).map_or(0, |case| case.bytes))
}

/// The same languages for what they know of themselves, before the project has a folder in the home.
pub(crate) fn known<T>(use_languages: impl FnOnce(&Languages<'_>) -> T) -> T {
    let none = || {
        let why = "what a language knows of itself is in no folder";
        Err(fastgate_diag::Diagnostic::error(&fastgate_diag::codes::run::NOT_RUN, why).boxed())
    };
    let (go, python) = (Go::new(&none, &none, false), Python::new(&none));
    let (web, cmake) = (Web::new(&none, false), Cmake::new(&none));
    use_languages(&run(&go, &python, &web, &cmake, &LINT))
}

/// The languages a run dispatches to, and the crate that places their build outputs. `go` holds
/// the run's project's shared Go build cache, `python` where its test times are kept, `web` its
/// Jest cache, `cmake` its folder of CMake builds, and `rust` how its builds share the run.
fn run<'a>(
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
    use fastgate_workspace::config::{Find, LoadOptions, RunKind, SuiteTool, load, test_project};

    /// The boundary whose tests `tool` runs, and a file that makes its project.
    fn boundary_of(tool: &str) -> (String, &'static str) {
        let (language, file) = match tool {
            "pytest" => ("python", "test_a.py"),
            "vitest" | "jest" | "bun" => ("typescript", "a.test.ts"),
            "cmake" => ("c", "CMakeLists.txt"),
            "dotnet" => ("csharp", "a.csproj"),
            _ => panic!("no language of the config has the tests of {tool}"),
        };
        let group = match language {
            "typescript" => format!("{{ tool: {tool} }}"),
            _ => "{}".to_owned(),
        };
        let text = format!("language: {language}\npaths: ['**']\ntest:\n  t: {group}\n");
        (text, file)
    }

    /// A target that nothing can run would start no test and still look green.
    #[test]
    fn each_test_tool_that_the_config_can_name_has_a_language_that_runs_it() {
        let folder = || unreachable!("no target runs");
        let go = Go::new(&folder, &folder, false);
        let python = Python::new(&folder);
        let web = Web::new(&folder, false);
        let cmake = Cmake::new(&folder);
        let languages = run(&go, &python, &web, &cmake, &LINT);
        for tool in SuiteTool::NAMES {
            let (boundary, file) = boundary_of(tool);
            let dir = tempfile::tempdir().expect("project folder");
            std::fs::write(dir.path().join(file), "").expect("a file of the project");
            test_project::write(dir.path(), &[("boundaries/fixture.yaml", &boundary)]);
            let find = Find::Upward(dir.path().to_owned());
            let loaded = load(&LoadOptions::files_only(find)).expect(tool);
            let target = &loaded.config.runs["fixture.t"];
            let RunKind::Suite(suite) = &target.kind else {
                panic!("{tool} is a suite");
            };
            assert_eq!(suite.tool.name(), tool);
            let language = languages.of(target).expect("a language of its own");
            let runner = language.runner(target, Schedule::Full);
            assert!(runner.is_some(), "{tool} loads and nothing runs it");
        }
    }
}
