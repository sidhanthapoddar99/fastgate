//! What each suite runner reads of its target.

mod refused;

use super::super::{Run, RunKind, run_of};
use super::*;
use crate::config::build::read::read_project;
use crate::config::de::Sink;
use crate::config::tree::toml_doc;
use std::path::Path;
use std::time::Duration;

/// What a target with these keys runs, or its faults, before the loader asks whether its runner is
/// built.
fn target(root: &Path, body: &str) -> Result<Run, Vec<Diagnostic>> {
    let tree = toml_doc::parse(&format!("[target.t]\n{body}"), Path::new("fastgate.toml"))?;
    let sink = Sink::default();
    let project = read_project(&tree, &sink);
    let mut faults = sink.into_diagnostics();
    assert!(faults.is_empty(), "{body}: {faults:#?}");
    let paths = Paths::new(root, None, &project, &mut faults);
    let budget = Duration::from_secs(30);
    run_of(&project.target["t"], false, budget, &paths, &mut faults).ok_or(faults)
}

fn suite(root: &Path, body: &str) -> Suite {
    let run = target(root, body).unwrap_or_else(|faults| panic!("{body}: {faults:#?}"));
    assert_eq!(run.budget, Some(Duration::from_secs(30)), "{body}");
    match run.kind {
        RunKind::Suite(suite) => suite,
        other => panic!("{body}: {other:?}"),
    }
}

fn plain(tool: SuiteTool) -> Suite {
    Suite {
        tool,
        paths: Vec::new(),
        args: Vec::new(),
        executable: None,
        launcher: Vec::new(),
        parallel: true,
    }
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|word| (*word).to_owned()).collect()
}

#[test]
fn a_runner_alone_is_a_whole_target_with_the_tools_own_defaults() {
    let root = tempfile::tempdir().expect("temp");
    let cmake = SuiteTool::Cmake {
        source: ".".into(),
        preset: None,
        build_type: None,
        configure: Vec::new(),
        reads: Vec::new(),
        looks: Vec::new(),
        share_compiles: true,
    };
    let dotnet = SuiteTool::Dotnet {
        project: None,
        configuration: None,
    };
    let unity = SuiteTool::Unity {
        mode: UnityMode::Edit,
    };
    let tools = [
        SuiteTool::Pytest {
            split: true,
            database: None,
            workers: super::PytestWorkers::Fixed(0),
            batch: None,
        },
        SuiteTool::Vitest {
            runtime: Default::default(),
        },
        SuiteTool::Jest,
        SuiteTool::Bun {
            isolate: true,
            bunfig: None,
            files: None,
        },
        cmake,
        dotnet,
        unity,
    ];
    assert_eq!(tools.each_ref().map(SuiteTool::name), SuiteTool::NAMES);
    for tool in tools {
        let body = format!("runner = '{}'", tool.name());
        assert_eq!(suite(root.path(), &body), plain(tool), "{body}");
    }
}

#[test]
fn the_shared_keys_reach_every_tool_that_reads_them() {
    let dir = tempfile::tempdir().expect("temp");
    let root = fastgate_base::path::canonical(dir.path()).expect("canonical");
    for runner in ["vitest", "jest", "bun"] {
        let body = format!(
            "runner = '{runner}'\npaths = ['src']\nargs = ['--bail']\nexecutable = 'bin/tool'\n\
             launcher = ['mise', 'exec', '--']\nparallel = false"
        );
        let suite = suite(&root, &body);
        assert_eq!(suite.paths, ["src"]);
        assert_eq!(suite.args, ["--bail"]);
        assert_eq!(suite.executable, Some(root.join("bin/tool")));
        assert_eq!(suite.launcher, ["mise", "exec", "--"]);
        assert!(!suite.parallel);
        assert!(RunKind::Suite(suite).one_thread());
    }
}

#[test]
fn each_tool_keeps_the_settings_that_are_its_own() {
    let dir = tempfile::tempdir().expect("temp");
    let root = fastgate_base::path::canonical(dir.path()).expect("canonical");
    std::fs::create_dir_all(root.join("native")).expect("folder");
    let tool = |body: &str| suite(&root, body).tool;
    assert_eq!(
        tool("runner = 'pytest'\nsplit = false"),
        SuiteTool::Pytest {
            split: false,
            database: None,
            workers: super::PytestWorkers::Fixed(0),
            batch: None,
        }
    );
    assert_eq!(
        tool("runner = 'bun'\nisolate = false"),
        SuiteTool::Bun {
            isolate: false,
            bunfig: None,
            files: None
        }
    );
    assert_eq!(
        tool("runner = 'unity'\nmode = 'play'"),
        SuiteTool::Unity {
            mode: UnityMode::Play
        }
    );
    let cmake = "runner = 'cmake'\nsource = 'native'\npreset = 'ci'\nprofile = 'Release'\n\
                 configure = ['-DTOKEN=x']\nshare-compiles = false\nargs = ['-LE', 'slow']";
    let suite = suite(&root, cmake);
    assert_eq!(
        suite.tool,
        SuiteTool::Cmake {
            source: "native".into(),
            preset: Some("ci".into()),
            build_type: Some("Release".into()),
            configure: words(&["-DTOKEN=x"]),
            reads: Vec::new(),
            looks: Vec::new(),
            share_compiles: false,
        }
    );
    // Any of them can hold a credential, so the run's redactor reads them all.
    let kind = RunKind::Suite(suite);
    let given: Vec<_> = kind.arguments().map(String::as_str).collect();
    assert_eq!(given, ["-LE", "slow", "-DTOKEN=x"]);

    let dotnet = "runner = 'dotnet'\nproject-file = 'native/All.slnx'\nprofile = 'Release'";
    let built = |project: String| SuiteTool::Dotnet {
        project: Some(project),
        configuration: Some("Release".into()),
    };
    assert_eq!(tool(dotnet), built("native/All.slnx".into()));
    // From another folder the same file needs its whole path.
    let whole = root.join("native/All.slnx").display().to_string();
    assert_eq!(tool(&format!("{dotnet}\ncwd = 'native'")), built(whole));
}
