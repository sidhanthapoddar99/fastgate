use super::*;
use crate::install::tests::checkout;
use std::path::PathBuf;

const VITEST: &str = "node_modules/vitest/package.json";
const LOCK: &str = "node_modules/.pnpm/lock.yaml";

fn suite(tool: SuiteTool, executable: Option<&str>, launcher: &[&str]) -> Suite {
    Suite {
        tool,
        paths: Vec::new(),
        args: Vec::new(),
        executable: executable.map(PathBuf::from),
        launcher: launcher.iter().map(|word| (*word).to_owned()).collect(),
        parallel: true,
    }
}

/// A folder of fastgate's home that a test never asks for.
fn unused() -> fastgate_diag::Result<PathBuf> {
    Ok(PathBuf::from("/unused"))
}

fn facts(files: &[(&str, &str)], suite: &Suite) -> (Vec<(String, String)>, Vec<String>) {
    let dir = checkout(files);
    let ask = |query: &ToolQuery| {
        assert_eq!(query.cwd, dir.path());
        Ok(format!("{} {}\n", query.program, query.args.join(" ")))
    };
    let found = inputs((dir.path(), dir.path()), suite, &ask, &unused).expect("inputs");
    let name = |path: PathBuf| {
        let own = path.strip_prefix(dir.path()).unwrap_or(&path);
        own.to_str().expect("text").to_owned()
    };
    let facts = found.facts.into_iter().map(Into::into).collect();
    (facts, found.files.into_iter().map(name).collect())
}

#[test]
fn a_pass_holds_the_versions_of_the_tool_and_its_runtime_and_the_install() {
    let installed = [(VITEST, r#"{"version":"5.1.2","bin":"a"}"#), (LOCK, "")];
    let fact = |name: &str, value: &str| (name.to_owned(), value.to_owned());
    let (found, files) = facts(
        &installed,
        &suite(
            SuiteTool::Vitest {
                runtime: Default::default(),
            },
            None,
            &[],
        ),
    );
    assert_eq!(
        found,
        [
            fact("node", "node --version"),
            fact("vitest", "5.1.2"),
            fact("loaded modules", "1"),
        ]
    );
    assert_eq!(files, [LOCK]);

    let bun = SuiteTool::Bun {
        isolate: true,
        bunfig: None,
    };
    let (found, files) = facts(&[], &suite(bun.clone(), None, &["mise", "exec", "--"]));
    assert_eq!(found, [fact("bun", "mise exec -- bun --version")]);
    assert!(files.is_empty());

    // A program of the target's own is asked, and is an input itself.
    let (found, files) = facts(&[], &suite(bun.clone(), Some("/opt/bun"), &[]));
    assert_eq!(found, [fact("/opt/bun", "/opt/bun --version")]);
    assert_eq!(files, ["/opt/bun"]);

    let package = "node_modules/a/package.json";
    let of = |version: &str| facts(&[(package, version)], &suite(bun.clone(), None, &[])).0;
    let one = of(r#"{"version":"1.0.0"}"#);
    assert_eq!(one[1].0, "node_modules");
    assert_ne!(one, of(r#"{"version":"1.0.1"}"#));
}

#[test]
fn what_cannot_be_asked_or_found_keys_no_pass() {
    let dir = checkout(&[(LOCK, "")]);
    let jest = suite(SuiteTool::Jest, None, &[]);
    let at = (dir.path(), dir.path());
    let of = |ask: &Ask<'_>| inputs(at, &jest, ask, &unused).expect_err("no key");
    assert_eq!(of(&|_| Err("no node".to_owned())), "no node");
    assert!(of(&|_| Ok("v24".to_owned())).contains("jest is not installed"));
}

/// fastgate names Jest's cache folder to it, so the folder is named before the first run makes
/// it. Vitest and Bun get none.
#[test]
fn the_folder_fastgate_gives_jest_for_its_cache_is_named_before_it_exists() {
    let jest = "node_modules/jest/package.json";
    let dir = checkout(&[(jest, r#"{"version":"30.0.0","bin":"a"}"#), (LOCK, "")]);
    let cache = dir.path().join("home/jest");
    let given = || Ok(cache.clone());
    let ask = |_: &ToolQuery| Ok("v24".to_owned());
    let at = (dir.path(), dir.path());
    let found = inputs(at, &suite(SuiteTool::Jest, None, &[]), &ask, &given).expect("inputs");
    assert_eq!(found.build_outputs, std::slice::from_ref(&cache));
    assert!(!cache.exists());
    let vitest = suite(
        SuiteTool::Vitest {
            runtime: Default::default(),
        },
        Some("/opt/vitest"),
        &[],
    );
    let found = inputs(at, &vitest, &ask, &given).expect("inputs");
    assert!(found.build_outputs.is_empty());
}
