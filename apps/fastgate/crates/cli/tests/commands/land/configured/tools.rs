use super::{Repo, git, postsubmit_log};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

#[test]
fn postsubmit_carries_concrete_tools_into_nested_fixtures() {
    if crate::common::guard_off() {
        return;
    }
    let repo = Repo::configured();
    let path = tool_path(&repo._temp.path().join("tools"));
    let nested = repo.home.join("nested");
    fs::create_dir(&nested).unwrap();
    let target = [
        "/bin/sh",
        "-ec",
        r#"test "$(pwd -P)" != "$2"
test "$CTL_ROOT" = "$(pwd -P)"
test "$CTL_TOOLS_ACTIVE_ROOT" = "$CTL_ROOT"
cd "$1"
HOME=$1 /bin/sh -ec '[ "$(fg-postsubmit-tool)" = concrete ]'"#,
        "fixture",
        nested.to_str().unwrap(),
        repo.main.to_str().unwrap(),
    ];
    fs::write(repo.main.join(".mise.toml"), "[tools]\n").unwrap();
    fs::write(
        repo.main.join("fastgate.toml"),
        format!(
            "[target.fixture]\nrunner = 'command'\ncommand = {}\n",
            serde_json::to_string(&target).unwrap()
        ),
    )
    .unwrap();
    git(&repo.main, &["add", ".mise.toml", "fastgate.toml"]);
    git(&repo.main, &["commit", "-qm", "declare fixture tooling"]);
    repo.branch("topic", "landed\n");
    let (report, code) = postsubmit(&repo, &path);
    assert_eq!(code, Some(0), "{report}\n{}", postsubmit_log(&report));
}

fn postsubmit(repo: &Repo, path: &str) -> (serde_json::Value, Option<i32>) {
    let scratch = repo.scratch.as_ref().unwrap().path().to_str().unwrap();
    let output = crate::common::fastgate(
        &repo.main,
        &repo.home,
        &["land", "topic", "--wait", "--postsubmit", "--json"],
        &[
            ("PATH", path),
            ("FASTGATE_POSTSUBMIT_WINDOW", "1ms"),
            ("FG_TEST_RUNTIME", scratch),
            (fastgate_queue::FIXED_QUEUE_CAPACITY_ENV, "1"),
        ],
    );
    (
        serde_json::from_slice(&output.stdout).unwrap(),
        output.status.code(),
    )
}

fn tool_path(tools: &Path) -> String {
    let (shim, concrete) = (tools.join("shims"), tools.join("concrete"));
    fs::create_dir_all(&shim).unwrap();
    fs::create_dir_all(&concrete).unwrap();
    executable(
        &shim.join("mise"),
        r#"#!/bin/bash
set -eu
[[ $* == 'env -s bash' && -f .mise.toml ]]
trusted=$(cd -- "${0%/*}/../../main" && pwd -P)
[[ $(pwd -P) == "$trusted" ]] || { echo 'untrusted activation root' >&2; exit 1; }
printf 'export PATH=%q\n' "${0%/*}/../concrete:$PATH"
"#,
    );
    executable(
        &shim.join("fg-postsubmit-tool"),
        "#!/bin/sh\necho 'a nested checkout cannot resolve the tool shim' >&2\nexit 1\n",
    );
    executable(
        &concrete.join("fg-postsubmit-tool"),
        "#!/bin/sh\necho concrete\n",
    );
    format!("{}:/usr/bin:/bin", shim.display())
}

fn executable(path: &Path, contents: &str) {
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}
