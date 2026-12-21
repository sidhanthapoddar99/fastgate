"""Starts pytest with fastgate's plugin: run.py <job file> -- <pytest's arguments>."""

import importlib.util
import json
import os
import sys

# Exits that pytest never gives. fastgate answers them with the command that installs pytest.
MISSING, TOO_OLD = 97, 98


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    with open(sys.argv[1], encoding="utf-8") as file:
        job = json.load(file)
    if job.get("batch"):
        # Only xdist may assign a worker role. This process is the controller.
        for key in ("PYTEST_XDIST_WORKER", "PYTEST_XDIST_WORKER_COUNT", "PYTEST_XDIST_TESTRUNUID"):
            os.environ.pop(key, None)
    args = sys.argv[3:]
    # `python -m pytest` puts the working folder where a script's own folder stands now.
    if not getattr(sys.flags, "safe_path", False):
        sys.path[0] = os.getcwd()
    try:
        import pytest
    except ModuleNotFoundError as error:
        if error.name != "pytest":
            raise
        return MISSING
    if not hasattr(pytest, "version_tuple"):  # New in 7.0, like the hooks the plugin needs.
        return TOO_OLD

    sys.argv[:] = [os.path.join(os.path.dirname(pytest.__file__), "__main__.py"), *args]
    # The plugin stays out of `sys.modules`, so no test and no time or file mock finds it there.
    spec = importlib.util.spec_from_file_location("fastgate_plugin", os.path.join(here, "plugin.py"))
    plugin = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(plugin)
    return pytest.main(args, plugins=[plugin.Plugin(os.environ.pop("FASTGATE_EVENTS"), job)])


# A process that a test spawns runs this file again under another name.
if __name__ == "__main__":
    sys.exit(main())
