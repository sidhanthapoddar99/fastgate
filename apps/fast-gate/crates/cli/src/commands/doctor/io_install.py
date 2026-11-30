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
    if seen.st_uid != owner or stat.S_IMODE(seen.st_mode) & 0o022:
        raise PermissionError("the systemd configuration directory is not owned and protected")
    return (seen.st_dev, seen.st_ino)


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
    directory = os.open(instance, DIRECTORY, dir_fd=base)
    try:
        directory_id = verify_directory(directory, owner)
        temp = ".fastgate-io-" + os.urandom(12).hex()
        flags = os.O_WRONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_CREAT | os.O_EXCL
        fd = os.open(temp, flags, 0o600, dir_fd=directory)
        try:
            with os.fdopen(fd, "wb") as output:
                output.write(content.encode("utf8"))
                output.flush()
                os.fchmod(output.fileno(), 0o644)
                os.fsync(output.fileno())
            if identity_at(base, instance) != directory_id:
                raise OSError("the systemd drop-in directory changed before publication")
            os.link(temp, filename, src_dir_fd=directory, dst_dir_fd=directory,
                    follow_symlinks=False)
            if identity_at(base, instance) != directory_id:
                if identity_at(directory, filename) == identity_at(directory, temp):
                    os.unlink(filename, dir_fd=directory)
                raise OSError("the systemd drop-in directory changed during publication")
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
            directory = os.open(part, DIRECTORY, dir_fd=directory)
            close.callback(os.close, directory)
            verify_directory(directory, 0)
        install_at(directory, instance, filename, content, 0)


if __name__ == "__main__":
    install(*sys.argv[1:])
    os.execv("/usr/bin/systemctl", ["systemctl", "daemon-reload"])
