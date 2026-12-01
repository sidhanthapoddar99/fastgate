import errno
import importlib
import os
import stat
import struct
import sys

import pytest


def preload():
    for name in os.environ.get("FASTGATE_PYTEST_PRELOAD", "").split():
        if not all(part.isidentifier() for part in name.split(".")):
            raise ValueError("invalid module name in FASTGATE_PYTEST_PRELOAD")
        importlib.import_module(name)


def ready_to_fork():
    if len(os.listdir("/proc/self/task")) != 1:
        return False
    for fd in os.listdir("/proc/self/fd"):
        try:
            if stat.S_ISSOCK(os.fstat(int(fd)).st_mode):
                return False
        except OSError as error:
            if error.errno != errno.EBADF:
                raise
    return True


def check():
    pid = os.fork()
    if pid == 0:
        try:
            with open(os.devnull, "r+b", buffering=0) as null:
                for fd in (0, 1, 2):
                    os.dup2(null.fileno(), fd)
            result = int(pytest.main(sys.argv[1:]))
        except BaseException:
            result = 3
        os._exit(result)
    return os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1])


preload()
while sys.stdin.buffer.read(1) == b"\x01" and ready_to_fork():
    sys.stdout.buffer.write(struct.pack("<i", check()))
