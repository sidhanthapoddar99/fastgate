"""Add attempt counts to pytest's JUnit report for fastgate."""

import sys
from copy import copy
from importlib.metadata import PackageNotFoundError, distribution
from pathlib import Path

import pytest
from _pytest import assertion, faulthandler, runner, unittest, warnings
from _pytest.junitxml import xml_key

PROPERTY = "fastgate.retries"
UNKNOWN_PROPERTY = "fastgate.retry-count-unknown"
PHASES = {"setup", "call", "teardown"}
MISSING = object()
BUILTIN_PROTOCOL = (runner, assertion, faulthandler, unittest, warnings)


def installed_rerunfailures():
    plugin = sys.modules.get("pytest_rerunfailures")
    origin = getattr(plugin, "__file__", None)
    if not origin:
        return None
    try:
        installed = distribution("pytest-rerunfailures")
    except PackageNotFoundError:
        return None
    if installed.version != "16.7":
        return None
    if Path(installed.locate_file("pytest_rerunfailures.py")).resolve() != Path(origin).resolve():
        return None
    return plugin


class ProtocolProof:
    def __init__(self, manager):
        self.manager = manager
        self.reruns = installed_rerunfailures()

    def verified(self):
        manager = self.manager
        protocols = manager.hook.pytest_runtest_protocol.get_hookimpls()
        allowed = BUILTIN_PROTOCOL + ((self.reruns,) if self.reruns else ())
        if not any(impl.plugin is runner for impl in protocols):
            return False
        if any(
            not any(
                impl.plugin is plugin and impl.function is plugin.pytest_runtest_protocol
                for plugin in allowed
            )
            for impl in protocols
        ):
            return False
        if any(manager.hasplugin(name) for name in ("flaky", "pytest_retry", "pytest-retry")):
            return False
        crash_hook = getattr(manager.hook, "pytest_handlecrashitem", None)
        trusted = getattr(self.reruns, "XDistHooks", None)
        return crash_hook is None or all(
            type(impl.plugin) is trusted
            and getattr(impl.function, "__func__", None) is trusted.pytest_handlecrashitem
            for impl in crash_hook.get_hookimpls()
        )

    @pytest.hookimpl(wrapper=True, tryfirst=True)
    def pytest_runtest_makereport(self):
        report = yield
        # xdist sends this flag with the phase. Late conftests can add hooks the
        # controller never loads, so verify on the process that made the report.
        report.fastgate_verified_protocol = self.verified()
        return report


def valid_index(index):
    return type(index) is int and index >= 0


def worker_key(report):
    return getattr(report, "node", None) or getattr(report, "worker_id", None)


class RetryCounts:
    def __init__(self):
        self.observed = {}

    def record(self, scope, report):
        index = getattr(report, "rerun", MISSING)
        if not valid_index(index):
            self.observed[scope] = None
        elif (indices := self.observed.setdefault(scope, set())) is not None:
            indices.add((worker_key(report), index))

    def reconcile(self, scopes, phases):
        indices = [getattr(phase, "rerun", 0) for phase in phases]
        if any(not valid_index(index) for index in indices):
            return None
        groups = [self.observed.get(scope, set()) for scope in scopes]
        if any(group is None for group in groups):
            return None
        observed = sum(len(group) for group in groups)
        # A replacement can report a worker-local index. Controller and phase
        # events cover retries that the last worker's index may leave out.
        return max(observed, *indices)


class FinalAttempts:
    """Feed the native JUnit reporter the final setup, call and teardown reports."""

    def __init__(self, write, proof, dist_each):
        self.write = write
        self.proof = proof
        self.dist_each = dist_each
        self.pending = {}
        self.retries = RetryCounts()

    def report(self, report):
        # A crash has no item_index. Its controller index can overlap a phase
        # index from the worker, so crash and phase reports count separately.
        crash_scope = (report.nodeid,)
        if report.when not in PHASES:
            if report.outcome == "rerun":
                self.retries.record(crash_scope, report)
            else:
                self.write(report)
            return
        worker = worker_key(report)
        item = getattr(report, "item_index", None)
        key = (report.nodeid, item, worker)
        phase_scope = (report.nodeid, item, worker if self.dist_each else None)
        if report.outcome == "rerun":
            self.retries.record(phase_scope, report)
        index = getattr(report, "rerun", MISSING)
        attempt, phases = self.pending.get(key, (index, []))
        if attempt != index and report.when == "setup":
            phases = []
        phases.append(report)
        if report.when != "teardown":
            self.pending[key] = (index, phases)
            return
        self.pending.pop(key, None)
        if any(phase.outcome == "rerun" for phase in phases):
            return
        self.write_phases(phases, (crash_scope, phase_scope))

    def write_phases(self, phases, scopes):
        evidence = None
        if self.proof.verified() and all(
            getattr(phase, "fastgate_verified_protocol", None) is True for phase in phases
        ):
            count = self.retries.reconcile(scopes, phases)
            evidence = (UNKNOWN_PROPERTY, "true") if count is None else (PROPERTY, count)
        for phase in phases:
            row = copy(phase)
            row.user_properties = [
                entry for entry in phase.user_properties if entry[0] not in (PROPERTY, UNKNOWN_PROPERTY)
            ]
            if evidence is not None:
                row.user_properties.append(evidence)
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
    worker_report = hasattr(config, "workerinput") and config.getoption("xmlpath", default=None)
    if xml is None and not worker_report:
        return
    manager = config.pluginmanager
    proof = ProtocolProof(manager)
    manager.register(proof)
    if xml is None:
        return
    reporter = FinalAttempts(
        xml.pytest_runtest_logreport, proof, config.getoption("dist", default=None) == "each"
    )
    # Re-register so pluggy sees the wrapper and pytest can still finalize its own XML.
    manager.unregister(xml)
    xml.pytest_runtest_logreport = reporter.report
    manager.register(xml)
    manager.register(reporter)
