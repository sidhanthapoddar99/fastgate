use super::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

const INVOCATION: &str = "a123456789abcdef0123456789abcdef";
const DIGIT_INVOCATION: &str = "3123456789abcdef0123456789abcdef";
const MODE: &str = "FGQ_TEST_INVOCATION_RESET";
/// This test's own path in the test binary, which runs it again as the child.
fn this_test() -> &'static str {
    concat!(
        module_path!(),
        "::an_owned_failed_scope_is_reset_by_its_invocation"
    )
    .trim_start_matches("fastgate_exec::")
}

#[test]
fn an_owned_failed_scope_is_reset_by_its_invocation() {
    if let Ok(mode) = std::env::var(MODE) {
        let invocation = if mode == "digit" {
            DIGIT_INVOCATION
        } else {
            INVOCATION
        };
        let unit = HeldUnit {
            dir: PathBuf::from("."),
            fd: Arc::new(fs::File::open(".").unwrap().into()),
            scope: Some(("fixture.scope".into(), invocation.into())),
            parent: None,
        };
        assert_eq!(unit.killed(), Ok(true));
        return;
    }
    for (mode, expected) in [
        ("same", "reset\n"),
        ("digit", "reset\n"),
        ("replaced", "successor failed\n"),
        ("named", "original failed\n"),
    ] {
        let fixture = tempfile::tempdir().unwrap();
        shim(fixture.path(), "systemctl", SHOW);
        shim(fixture.path(), "busctl", BUS);
        fs::write(fixture.path().join("state"), "original failed\n").unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", this_test()])
            .current_dir(fixture.path())
            .env("PATH", fixture.path())
            .env(MODE, mode)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{mode}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert_eq!(
            fs::read_to_string(fixture.path().join("state")).unwrap(),
            expected,
            "{mode}"
        );
    }
}

fn shim(dir: &Path, name: &str, script: &str) {
    let path = dir.join(name);
    fs::write(&path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

const SHOW: &str = r#"#!/bin/sh
set -eu
[ "$2" = show ]
invocation=a123456789abcdef0123456789abcdef
if [ "$FGQ_TEST_INVOCATION_RESET" = digit ]; then
    invocation=3123456789abcdef0123456789abcdef
fi
printf '%s\n' LoadState=loaded ActiveState=failed Result=oom-kill "InvocationID=$invocation"
"#;

const BUS: &str = r#"#!/bin/sh
set -eu
object=/org/freedesktop/systemd1/unit/a123456789abcdef0123456789abcdef
first=161
if [ "$FGQ_TEST_INVOCATION_RESET" = digit ]; then
    object=/org/freedesktop/systemd1/unit/_33123456789abcdef0123456789abcdef
    first=49
fi
case "$8" in
    GetUnitByInvocationID)
        [ "$9 ${10} ${11}" = "ay 16 $first" ]
        path=$object
        case "$FGQ_TEST_INVOCATION_RESET" in
            replaced) printf '%s\n' 'successor failed' > state ;;
            named) path=/org/freedesktop/systemd1/unit/fixture_2escope ;;
        esac
        printf '{"type":"o","data":["%s"]}\n' "$path"
        ;;
    ResetFailed)
        [ "$6" = "$object" ] || {
            printf '%s\n' 'wrong unit reset' > state
            exit 2
        }
        [ "$FGQ_TEST_INVOCATION_RESET" != replaced ] || exit 1
        printf '%s\n' reset > state
        ;;
    *) exit 2 ;;
esac
"#;
