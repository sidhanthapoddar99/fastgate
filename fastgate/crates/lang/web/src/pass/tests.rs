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
        threads: None,
    }
}

fn facts(files: &[(&str, &str)], suite: &Suite) -> (Vec<(String, String)>, Vec<String>) {
    let dir = checkout(files);
    let ask = |query: &ToolQuery| {
        assert_eq!(query.cwd, dir.path());
        Ok(format!("{} {}\n", query.program, query.args.join(" ")))
    };
    let found = inputs(dir.path(), dir.path(), suite, &ask).expect("inputs");
    let name = |path: PathBuf| {
        let own = path.strip_prefix(dir.path()).unwrap_or(&path);
        own.to_str().expect("text").to_owned()
    };
    (found.facts, found.files.into_iter().map(name).collect())
}

#[test]
fn a_pass_holds_the_versions_of_the_tool_and_its_runtime_and_the_install() {
    let installed = [(VITEST, r#"{"version":"5.1.2","bin":"a"}"#), (LOCK, "")];
    let fact = |name: &str, value: &str| (name.to_owned(), value.to_owned());
    let (found, files) = facts(&installed, &suite(SuiteTool::Vitest, None, &[]));
    assert_eq!(
        found,
        [fact("node", "node --version"), fact("vitest", "5.1.2")]
    );
    assert_eq!(files, [LOCK]);

    let bun = SuiteTool::Bun { isolate: true };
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
    let of = |ask: &Ask<'_>| inputs(dir.path(), dir.path(), &jest, ask).expect_err("no key");
    assert_eq!(of(&|_| Err("no node".to_owned())), "no node");
    assert!(of(&|_| Ok("v24".to_owned())).contains("jest is not installed"));
}
