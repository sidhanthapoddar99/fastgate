import errno
import importlib
import importlib.util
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


def module_paths():
    paths = set()
    for module in tuple(sys.modules.values()):
        filename = getattr(module, "__file__", None)
        if filename is not None:
            paths.add(os.path.abspath(filename))
            if filename.endswith(".pyc"):
                paths.add(os.path.abspath(importlib.util.source_from_cache(filename)))
        paths.update(os.path.abspath(path) for path in getattr(module, "__path__", ()))
    return paths


def module_inputs():
    inputs = {}
    for path in module_paths():
        info = os.stat(path)
        inputs[path] = (
            info.st_dev, info.st_ino, info.st_size, info.st_mtime_ns, info.st_ctime_ns
        )
    return inputs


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


def run():
    preload()
    before = module_inputs()
    while sys.stdin.buffer.read(1) == b"\x01":
        try:
            if not ready_to_fork() or module_inputs() != before:
                return
        except OSError:
            return
        result = check()
        try:
            if module_inputs() != before:
                return
        except OSError:
            return
        sys.stdout.buffer.write(struct.pack("<i", result))


run()
