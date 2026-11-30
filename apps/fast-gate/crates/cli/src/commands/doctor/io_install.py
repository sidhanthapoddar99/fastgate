"""Publish only the approved drop-in through systemd's pinned directory."""

from contextlib import ExitStack
import os
from pathlib import PurePosixPath
import re
import stat
import sys

DIRECTORY = os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC
SYSTEMD = PurePosixPath("/etc/systemd/system")
DROP_IN = "60-fastgate-io-accounting.conf"


def verify_directory(fd, owner):
    seen = os.fstat(fd)
    if (not stat.S_ISDIR(seen.st_mode) or seen.st_uid != owner
            or stat.S_IMODE(seen.st_mode) & 0o022):
        raise PermissionError("the systemd configuration directory is not owned and protected")
    return (seen.st_dev, seen.st_ino)


def mount_id(fd):
    with open(f"/proc/self/fdinfo/{fd}", encoding="ascii") as info:
        ids = [line.split(":", 1)[1].strip() for line in info if line.startswith("mnt_id:")]
    if len(ids) != 1 or not ids[0].isdecimal() or int(ids[0]) == 0:
        raise OSError("the systemd configuration mount could not be verified")
    return int(ids[0])


def open_directory(parent, name, owner):
    fd = os.open(name, DIRECTORY, dir_fd=parent)
    try:
        verify_directory(fd, owner)
        if mount_id(fd) != mount_id(parent):
            raise PermissionError("the systemd configuration path crosses a mount")
        return fd
    except BaseException:
        os.close(fd)
        raise


def verify_name(parent, name, pinned, owner):
    current = open_directory(parent, name, owner)
    try:
        if verify_directory(current, owner) != verify_directory(pinned, owner):
            raise OSError("the systemd drop-in directory changed during installation")
    finally:
        os.close(current)


def identity_at(parent, name):
    seen = os.stat(name, dir_fd=parent, follow_symlinks=False)
    return (seen.st_dev, seen.st_ino)


def install_at(base, instance, filename, content, owner):
    if re.fullmatch(r"user@[0-9]+\.service\.d", instance) is None or filename != DROP_IN:
        raise ValueError("the approved path is not a user manager drop-in")
    verify_directory(base, owner)
    try:
        os.mkdir(instance, mode=0o755, dir_fd=base)
    except FileExistsError:
        pass
    directory = open_directory(base, instance, owner)
    try:
        temp = ".fastgate-io-" + os.urandom(12).hex()
        flags = os.O_WRONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_CREAT | os.O_EXCL
        fd = os.open(temp, flags, 0o600, dir_fd=directory)
        try:
            with os.fdopen(fd, "wb") as output:
                output.write(content.encode("utf8"))
                output.flush()
                os.fchmod(output.fileno(), 0o644)
                os.fsync(output.fileno())
            verify_name(base, instance, directory, owner)
            os.link(temp, filename, src_dir_fd=directory, dst_dir_fd=directory,
                    follow_symlinks=False)
            try:
                verify_name(base, instance, directory, owner)
            except OSError:
                if identity_at(directory, filename) == identity_at(directory, temp):
                    os.unlink(filename, dir_fd=directory)
                raise
            os.fsync(directory)
        finally:
            os.unlink(temp, dir_fd=directory)
    finally:
        os.close(directory)


def install(approved_path, content):
    if os.geteuid() != 0:
        raise PermissionError("the systemd repair needs root")
    relative = PurePosixPath(approved_path).relative_to(SYSTEMD)
    instance, filename = relative.parts
    with ExitStack() as close:
        directory = os.open("/", DIRECTORY)
        close.callback(os.close, directory)
        verify_directory(directory, 0)
        for part in SYSTEMD.parts[1:]:
            directory = open_directory(directory, part, 0)
            close.callback(os.close, directory)
        install_at(directory, instance, filename, content, 0)


def install_and_reload(approved_path, content):
    install(approved_path, content)
    os.execv("/usr/bin/systemctl", ["systemctl", "daemon-reload"])


if __name__ == "__main__":
    install_and_reload(*sys.argv[1:])
