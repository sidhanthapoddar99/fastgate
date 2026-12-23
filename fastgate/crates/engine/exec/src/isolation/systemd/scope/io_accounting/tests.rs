use super::*;

#[test]
fn the_installer_refuses_an_instance_redirected_to_another_unit() {
    const EXERCISE: &str = r#"
import os
from pathlib import Path
import sys
scope = {"__name__": "installer_fixture"}
exec(sys.argv[1], scope)
root = Path(sys.argv[2])
root.chmod(0o700)
instance = "user@1000.service.d"
destination = scope["DROP_IN"]
content = "[Service]\nDelegate=cpu io memory pids\n"
other = root / "user@.service.d"
other.mkdir()
(root / instance).symlink_to(other, target_is_directory=True)
fd = os.open(root, scope["DIRECTORY"])
try:
    scope["install_at"](fd, instance, destination, content, os.getuid())
except OSError:
    pass
else:
    raise AssertionError("installer followed the redirected unit")
assert not list(other.iterdir())
(root / instance).unlink()
(root / instance).mkdir(mode=0o700)
original_mount = scope["mount_id"]
instance_inode = (root / instance).stat().st_ino
assert (root / instance).stat().st_dev == os.fstat(fd).st_dev
# A same-device bind can preserve device, inode, ownership and mode. Only its mount ID differs.
scope["mount_id"] = lambda candidate: (
    original_mount(candidate) + 1 if os.fstat(candidate).st_ino == instance_inode
    else original_mount(candidate)
)
scope["install"] = lambda _path, data: scope["install_at"](fd, instance, destination, data, os.getuid())
from unittest.mock import patch
with patch.object(os, "execv") as reload:
    try:
        scope["install_and_reload"]("unused", content)
    except PermissionError as error:
        assert "crosses a mount" in str(error)
    else:
        raise AssertionError("installer accepted a separate mount")
    reload.assert_not_called()
assert not list((root / instance).iterdir())
scope["mount_id"] = original_mount
scope["install_at"](fd, instance, destination, content, os.getuid())
path = root / instance / destination
assert path.read_text() == content
try:
    scope["install_at"](fd, instance, destination, "replacement", os.getuid())
except FileExistsError:
    pass
else:
    raise AssertionError("installer replaced the existing drop-in")
assert list((root / instance).iterdir()) == [path]
assert path.read_text() == content
os.close(fd)
"#;
    let base = tempfile::tempdir().expect("fixture");
    let output = fastgate_base::launch::output(
        Command::new("/usr/bin/python3")
            .args(["-I", "-S", "-c", EXERCISE, INSTALLER])
            .arg(base.path()),
    )
    .expect("unprivileged installer fixture");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn the_drop_in_keeps_every_controller_and_adds_io_once() {
    let fix = from_controllers("user@1000.service", parse("cpu memory pids").unwrap())
        .expect("a drop-in");
    assert_eq!(fix.content, "[Service]\nDelegate=cpu io memory pids\n");
    assert_eq!(
        fix.path,
        "/etc/systemd/system/user@1000.service.d/60-fastgate-io-accounting.conf"
    );
    assert!(from_controllers("user@1000.service", parse("io memory").unwrap()).is_none());
    assert!(
        parse("cpu Memory").is_err(),
        "a controller name is lowercase"
    );
}

#[test]
fn a_drop_in_waits_until_the_manager_starts_after_it() {
    use std::time::{Duration, SystemTime};
    let dir = tempfile::tempdir().expect("a folder");
    let (drop_in, socket) = (dir.path().join("drop-in"), dir.path().join("private"));
    let made = |path: &Path, ago: u64| {
        let file = std::fs::File::create(path).expect("a file");
        let at = SystemTime::now() - Duration::from_secs(ago);
        file.set_modified(at).expect("its time");
    };
    made(&socket, 100);
    assert_eq!(placed_at(&drop_in, &socket), Placed::No);
    made(&drop_in, 10);
    assert_eq!(placed_at(&drop_in, &socket), Placed::Waits);
    made(&socket, 1);
    assert_eq!(placed_at(&drop_in, &socket), Placed::Stands);
    std::fs::remove_file(&socket).expect("gone");
    assert_eq!(placed_at(&drop_in, &socket), Placed::Waits);
}
