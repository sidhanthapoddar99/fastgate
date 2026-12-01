use super::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

const INVOCATION: &str = "a123456789abcdef0123456789abcdef";
const MODE: &str = "FGQ_TEST_INVOCATION_RESET";
const TEST: &str = "scope::oom::reset_tests::an_owned_failed_scope_is_reset_by_its_invocation";

#[test]
fn an_owned_failed_scope_is_reset_by_its_invocation() {
    if std::env::var_os(MODE).is_some() {
        let unit = HeldUnit {
            dir: PathBuf::from("."),
            fd: Arc::new(fs::File::open(".").unwrap().into()),
            scope: Some(("fixture.scope".into(), INVOCATION.into())),
        };
        assert_eq!(unit.killed(), Ok(true));
        return;
    }
    for (mode, expected) in [
        ("same", "reset\n"),
        ("replaced", "successor failed\n"),
        ("named", "original failed\n"),
    ] {
        let fixture = tempfile::tempdir().unwrap();
        shim(fixture.path(), "systemctl", SHOW);
        shim(fixture.path(), "busctl", BUS);
        fs::write(fixture.path().join("state"), "original failed\n").unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST])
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
printf '%s\n' LoadState=loaded ActiveState=failed Result=oom-kill InvocationID=a123456789abcdef0123456789abcdef
"#;

const BUS: &str = r#"#!/bin/sh
set -eu
case "$8" in
    GetUnitByInvocationID)
        [ "$9 ${10} ${11}" = "ay 16 161" ]
        path=/org/freedesktop/systemd1/unit/a123456789abcdef0123456789abcdef
        case "$FGQ_TEST_INVOCATION_RESET" in
            replaced) printf '%s\n' 'successor failed' > state ;;
            named) path=/org/freedesktop/systemd1/unit/fixture_2escope ;;
        esac
        printf '{"type":"o","data":["%s"]}\n' "$path"
        ;;
    ResetFailed)
        [ "$6" = /org/freedesktop/systemd1/unit/a123456789abcdef0123456789abcdef ] || {
            printf '%s\n' 'wrong unit reset' > state
            exit 2
        }
        [ "$FGQ_TEST_INVOCATION_RESET" != replaced ] || exit 1
        printf '%s\n' reset > state
        ;;
    *) exit 2 ;;
esac
"#;
