"""Add attempt counts to pytest's JUnit report for fastgate."""

from copy import copy
from importlib.metadata import version

import pytest
from _pytest.junitxml import xml_key

PROPERTY = "fastgate.retries"
PHASES = {"setup", "call", "teardown"}


class FinalAttempts:
    """Feed the native JUnit reporter the final setup, call and teardown reports."""

    def __init__(self, write):
        self.write = write
        self.pending = {}

    def report(self, report):
        if report.when not in PHASES:
            # An xdist crash report can precede its replacement attempt.
            if report.outcome != "rerun":
                self.write(report)
            return
        key = (
            report.nodeid,
            getattr(report, "worker_id", None),
            getattr(report, "item_index", None),
        )
        index = getattr(report, "rerun", 0)
        attempt, phases = self.pending.get(key, (index, []))
        if attempt != index:
            phases = []
        phases.append(report)
        if report.when != "teardown":
            self.pending[key] = (index, phases)
            return
        self.pending.pop(key, None)
        if any(phase.outcome == "rerun" for phase in phases):
            return
        self.write_phases(phases, index)

    def write_phases(self, phases, index):
        for phase in phases:
            row = copy(phase)
            row.user_properties = [*phase.user_properties, (PROPERTY, index)]
            self.write(row)

    @pytest.hookimpl(tryfirst=True)
    def pytest_sessionfinish(self):
        # An unfinished attempt cannot carry proof. Preserve any failure it reported.
        for _, phases in self.pending.values():
            for phase in phases:
                if phase.failed:
                    self.write(phase)


@pytest.hookimpl(trylast=True)
def pytest_configure(config):
    xml = config.stash.get(xml_key, None)
    if xml is None:
        return
    manager = config.pluginmanager
    # These versions expose the attempt index on each phase, including xdist reports.
    has_reruns = manager.hasplugin("rerunfailures") or manager.hasplugin("pytest_rerunfailures")
    if has_reruns and version("pytest-rerunfailures") != "16.7":
        return
    reporter = FinalAttempts(xml.pytest_runtest_logreport)
    # Re-register so pluggy sees the wrapper and pytest can still finalize its own XML.
    manager.unregister(xml)
    xml.pytest_runtest_logreport = reporter.report
    manager.register(xml)
    manager.register(reporter)
