"""Gives a pytest process its own files and reports each case to fastgate as it ends."""

import faulthandler
from hashlib import sha256
import json
import os
import sys
from itertools import groupby
from time import perf_counter

import pytest

# Bound here, because a test may replace them.
clock, dumps, pid, real, write = perf_counter, json.dumps, os.getpid, os.path.realpath, os.write
loads, opened = json.loads, open
MESSAGE, OUTPUT = 8 << 10, 64 << 10
FIXTURES = 20  # That many of a process are named, the costliest first.
# Plugins that may end a case and start it over.
AGAIN = ("flaky", "pytest_retry", "pytest-retry", "rerunfailures")
CONTROLLER = ("pytest_configure_node", "pytest_testnodedown")


class Case:
    def __init__(self, file, name):
        self.file, self.name, self.began = file, name, clock()
        self.outcome, self.seconds, self.setups, self.reruns = None, 0.0, 0, 0
        self.around = 0.0  # The seconds of its setup and teardown.
        self.message, self.output, self.ended, self.took = "", "", False, 0.0


class Selection:
    """One rule for pytest's own collection and for each xdist worker's collection."""

    def __init__(self, root, holds, places):
        self.root, self.holds, self.places = root, holds, tuple(places)
        self.numbers = {}

    def path(self, path):
        """`path` relative to the root. A file behind a link keeps the name that pytest used."""
        path = str(path)
        if not path.startswith(self.root):
            path = real(path)
        return (path[len(self.root) :] if path.startswith(self.root) else path).replace(os.sep, "/")

    def key(self, item):
        """The file and the rest of the ID, from pytest's own nodes and never by a cut at `::`."""
        module = item.getparent(pytest.File)
        name = item.nodeid[len(module.nodeid) :] if module else item.nodeid
        file = self.path(module.path if module else item.path)
        return self.number(item, file, name[2:] if name.startswith("::") else name)

    def number(self, node, file, name):
        nodes = self.numbers.setdefault((file, name), [])
        if not any(node is other for other in nodes):
            nodes.append(node)
        number = next(i for i, other in enumerate(nodes, 1) if node is other)
        return file, name if number == 1 else "%s#%d" % (name, number)

    def in_places(self, file):
        return any(in_place(file, place) for place in self.places)

    def leaves_out(self, file):
        """Whether no case of `file` can be chosen, which only a choice of places says."""
        return bool(self.places) and not self.holds and not self.in_places(file)

    def skips(self, path):
        """Whether pytest need not load `path`. pytest 7 makes a package from its `__init__.py`."""
        return not (path.name in ("conftest.py", "__init__.py") or path.is_dir()) and self.leaves_out(self.path(path))

    def takes(self, key):
        if self.in_places(key[0]):
            return True
        name = ("%s %s" % key).partition(" ")[2]
        return any(text in name for text in self.holds)


def in_place(file, text):
    """Whether `file` lies at the place `text` names: from the root for `./x`, or whole components."""
    path = (text[2:] if text.startswith("./") else text).rstrip("/")
    if not path or not ("/" in text or "." in text):
        return False
    if text.startswith("./"):
        return file == path or file.startswith(path + "/")
    return ("/%s/" % path) in ("/%s/" % file)


class Plugin(Selection):
    def __init__(self, events, job, worker_bootstrap):
        places = job.get("places") or ()
        super().__init__(real(job["root"]) + os.sep, job.get("holds"), places)
        flags = os.O_WRONLY | os.O_APPEND | os.O_CREAT | getattr(os, "O_BINARY", 0)
        self.fd, self.pid, self.lines = os.open(events, flags, 0o600), pid(), 0
        self.worker_bootstrap = worker_bootstrap
        self.filter_args = (self.root, self.holds, list(places))
        self.prefix = real(sys.prefix) + os.sep
        self.mine = None if job.get("mine") is None else set(job["mine"])
        self.others = set(job.get("others") or ())
        self.exact_filter = job.get("exact_filter")
        self.cases, self.worker = job.get("cases"), job.get("worker")
        self.skip = set(job.get("skip") or ())
        self.until, self.cap = set(job.get("until") or ()), job.get("cap")
        self.ends, self.told = job.get("ends"), None
        # Kept here, because a test may replace them for good. The files by their place in its order.
        self.claims, self.make, self.shut = job.get("claims"), os.open, os.close
        self.order, self.own = {}, set()
        self.stderr = os.dup(2)  # pytest puts a file in the place of the first one.
        self.keys, self.open, self.origins = {}, {}, set()
        # Per file: planned cases that have not ended, seconds spent, fixture names its cases use.
        self.left, self.spent, self.uses = {}, {}, {}
        self.collected, self.file, self.session_fixtures = False, None, set()
        # Per fixture: the seconds of its own setup and how often it ran. Per open setup: the
        # seconds of the fixtures that it asked for while it ran.
        self.fixtures, self.asked = {}, []
        # Per item: how often its setup began, and its function. A retry by any plugin counts here.
        self.runs = {}
        version, root = pytest.__version__, real(job["root"])
        self.send("start", v=1, tool="pytest", version=version, root=root)

    def send(self, kind, **fields):
        # A child that a test forked holds this plugin too. Its results are not this process's.
        if pid() != self.pid:
            return
        line = dumps({"t": kind, **{k: clean(v) for k, v in fields.items() if v is not None}}) + "\n"
        if write(self.fd, line.encode()) != len(line):
            raise OSError("fastgate's event file took only a part of a line")
        self.lines += 1

    def pytest_plugin_registered(self, plugin):
        """pytest replays early registrations too, including plugins loaded with -p."""
        path = origin(plugin) if isinstance(plugin, type(sys)) else None
        if not isinstance(path, str) or not path.endswith(".py"):
            return
        if path.startswith(self.prefix):
            return
        source = real(path)
        if not source.startswith(self.root) or source.startswith(self.prefix):
            return
        if not source.endswith(".py"):
            return
        if os.path.basename(source) == "conftest.py":
            return  # Already counted as a setting of the suite.
        try:
            with opened(source, "rb") as stream:
                digest = sha256(stream.read()).hexdigest()
        except OSError:
            return  # Leave unknown reads to the normal file observer.
        self.send("plugin", path=self.path(path), digest=digest)

    def owns(self, file):
        if self.leaves_out(file):
            return False
        # The group without a list takes all that no other group got, so no file is lost.
        return file not in self.others if self.mine is None else file in self.mine

    @pytest.hookimpl(tryfirst=True)
    def pytest_sessionstart(self, session):
        self.plugins, self.base = session.config.pluginmanager, str(session.config.rootpath)
        self.controller = self.plugins.hasplugin("dsession")
        limit = session.config.getoption("maxfail", 0)
        if limit and not self.controller:
            # A failure may only miss a file of another process, so fastgate counts them, over all.
            self.send("stops", after=limit)
            session.config.option.maxfail = 0
        self.again = any(self.plugins.hasplugin(name) for name in AGAIN)
        why = self.alone(session.config.option)
        if why:
            self.send("alone", why=why)
            if self.worker:
                raise pytest.UsageError("fastgate runs these tests in one process: " + why)
        chosen = self.mine is not None or self.others or self.cases is not None or self.skip
        if self.controller and chosen:
            raise pytest.UsageError("fastgate cannot choose files or leave out cases under pytest-xdist")
        # Code that asks for its worker finds it here, as under xdist. Not before: a plugin that
        # looks while pytest is configured would also expect entries that only xdist can give.
        if self.worker:
            session.config.workerinput = dict(self.worker)

    def alone(self, option):
        """Why the tests need one pytest process, as the project's own settings have it."""
        if self.controller:
            return "pytest-xdist runs them"
        for plugin in self.plugins.get_plugins():
            if os.path.basename(getattr(plugin, "__file__", None) or "") == "conftest.py":
                if any(hasattr(plugin, hook) for hook in CONTROLLER):
                    return "a conftest.py has a hook for pytest-xdist's controller"
        if getattr(option, "cov_source", None) and not getattr(option, "no_cov", False):
            return "pytest-cov measures them together"
        if getattr(option, "xmlpath", None) or getattr(option, "htmlpath", None):
            return "pytest writes one report file"
        return None

    def pytest_ignore_collect(self, collection_path):
        # pytest 7 makes a package from its `__init__.py`; cases in it are left out later.
        if collection_path.name in ("conftest.py", "__init__.py") or collection_path.is_dir():
            return None
        return None if self.owns(self.path(collection_path)) else True

    @pytest.hookimpl(hookwrapper=True)
    def pytest_make_collect_report(self, collector):
        began, file = clock(), self.path(collector.path)
        module = isinstance(collector, pytest.File) and not isinstance(collector, pytest.Package)
        if module:
            self.modules(None)
        report = (yield).get_result()
        if module and not self.owns(file):
            return
        if module:
            self.spent[file] = self.spent.get(file, 0.0) + clock() - began
            self.left.setdefault(file, 0)
            self.modules(file)
        if not report.passed:
            name = self.number(collector, file, "")[1] or None
            message, output = told(report)
            self.send(
                "case", file=file, name=name, outcome=report.outcome, ms=0.0, attempts=1,
                message=message[:MESSAGE], output=output[:OUTPUT],
            )  # fmt: skip

    @pytest.hookimpl(trylast=True)
    def pytest_collection_modifyitems(self, config, items):
        mine = [(self.key(item), item) for item in items]
        mine = [(key, item) for key, item in mine if self.owns(key[0])]
        if self.cases is not None:
            asked = set(self.cases)
            config.hook.pytest_deselected(items=[item for key, item in mine if "%s %s" % key not in asked])
            mine = [(key, item) for key, item in mine if "%s %s" % key in asked]
            if not self.exact_filter:
                for case in sorted(asked - {"%s %s" % key for key, _ in mine}):
                    self.send("fault", message="pytest found no case %s" % case)
        if self.holds is not None:
            mine = [(key, item) for key, item in mine if self.takes(key)]
        if self.skip:
            out = [(key, item) for key, item in mine if "%s %s" % key in self.skip]
            config.hook.pytest_deselected(items=[item for _, item in out])
            mine = [(key, item) for key, item in mine if "%s %s" % key not in self.skip]
            for file, name in (key for key, _ in out):
                self.send("case", file=file, name=name, outcome="skipped", ms=0.0, attempts=1)
        if self.until:
            mine = mine[: max((n for n, (key, _) in enumerate(mine, 1) if key[0] in self.until), default=0)]
        items[:] = [item for _, item in mine]

    @pytest.hookimpl(trylast=True)
    def pytest_collection_finish(self, session):
        for item in session.items:
            file = self.key(item)[0]
            self.uses.setdefault(file, set()).update(getattr(item, "fixturenames", ()))
            self.left[file] = self.left.get(file, 0) + 1
        self.collected = True
        files = [file for file, _ in groupby(self.key(item)[0] for item in session.items)]
        if self.claims and len(files) == len(set(files)):  # Only a whole file can go elsewhere.
            self.order = {file: str(place) for place, file in enumerate(files)}
            self.send("order", files=files)
        for file in [file for file, left in self.left.items() if not left]:
            self.end_file(file, True)

    @pytest.hookimpl(optionalhook=True)
    def pytest_configure_node(self, node):
        # Each local worker has its own interpreter. Only the controller writes
        # the event stream, so let xdist return their paths with the results.
        if self.holds is not None:
            node.workerinput["fastgate_filter"] = self.filter_args
        if node.gateway.spec.popen and not node.gateway.spec.chdir:
            try:
                channel = node.gateway.remote_exec(self.worker_bootstrap)
                channel.send(__file__)
                channel.waitclose()
            except (AttributeError, OSError, ValueError, RuntimeError):
                # A worker that cannot host our reporter still runs its own tests.
                pass

    @pytest.hookimpl(optionalhook=True)
    def pytest_testnodedown(self, node, error):
        output = getattr(node, "workeroutput", None) or {}
        if self.holds is not None and not error and not output.get("fastgate_filtered"):
            self.send("fault", message="a pytest-xdist worker did not confirm the test filter")
        self.report_modules(None, output.get("loaded_paths", ()))

    @pytest.hookimpl(optionalhook=True)
    def pytest_xdist_node_collection_finished(self, ids):
        if not self.collected:
            for nodeid in ids:
                file = self.split(nodeid)[0]
                self.left[file] = self.left.get(file, 0) + 1
        self.collected = True

    def split(self, nodeid):
        """xdist's controller has the text of an ID and no node."""
        file, _, name = nodeid.partition("::")
        return self.path(os.path.join(self.base, file)), name

    @pytest.hookimpl(hookwrapper=True, tryfirst=True)
    def pytest_runtest_protocol(self, item, nextitem):
        self.keys[item.nodeid] = self.key(item)
        counts = self.runs.setdefault(item, [0, 0])
        yield
        if not self.controller:
            self.finish(item.nodeid, max(counts))
        if nextitem is not None:
            if not self.claim(self.key(nextitem)[0]):
                self.drop(nextitem)
            elif self.ends:
                self.end_early(item, nextitem)

    @pytest.hookimpl(tryfirst=True)
    def pytest_runtestloop(self, session):
        if self.ends and session.items and not self.controller:  # It may be told while it collects.
            self.end_early(None, session.items[0])

    def claim(self, file):
        """Whether `file` is still its own. fastgate may give the last files that wait here to another
        process. Whoever makes the claim of a file first has that one and all after it."""
        if file not in self.order or file in self.own or pid() != self.pid:
            return True
        try:
            self.shut(self.make(self.claims + self.order[file], os.O_CREAT | os.O_EXCL))
        except FileExistsError:
            return False
        except OSError:  # A test took the folder away. Two may run the file now, and none loses it.
            pass
        self.own.add(file)
        return True

    def drop(self, following, keep=0):
        """Leaves out the cases from the place `keep` on, `following` or a later one, and names those
        that no other process has."""
        items, names = following.session.items, {}
        keep = max(keep, next(n for n, other in enumerate(items) if other is following))
        for other in items[keep:]:  # A file that lost a case has no end, so it proves nothing.
            file, name = self.key(other)
            self.left.pop(file, None)
            names.setdefault(file, []).append(name)
        for file, lost in names.items():
            if not self.claim(file):
                break
            self.send("unrun", file=file, names=lost)
        del items[keep:]  # pytest walks this very list.

    def end_early(self, item, following):
        """Drops the cases after the last file that fastgate asks for, once it has said which. It
        asks for none when nothing counts any more, and then the rest of this file goes too."""
        try:
            with opened(self.ends, encoding="utf-8") as file:
                until = set(loads(file.read()))
        except FileNotFoundError:
            return
        if until == self.told or until and item and self.key(following)[0] == self.key(item)[0]:
            return
        self.told = until
        asked = (n for n, other in enumerate(following.session.items, 1) if self.key(other)[0] in until)
        self.drop(following, max(asked, default=0))

    @pytest.hookimpl(hookwrapper=True)
    def pytest_runtest_setup(self, item):
        self.runs.setdefault(item, [0, 0])[0] += 1
        yield

    @pytest.hookimpl(hookwrapper=True)
    def pytest_pyfunc_call(self, pyfuncitem):
        self.runs.setdefault(pyfuncitem, [0, 0])[1] += 1
        yield

    def pytest_runtest_logstart(self, nodeid):
        if nodeid in self.open:  # Another attempt, by a plugin that starts the case over.
            return
        case = self.open[nodeid] = Case(*(self.keys.get(nodeid) or self.split(nodeid)))
        self.file = case.file
        self.send("begin", file=case.file, name=case.name)
        # Every thread's stack goes to the log, then the process ends and the case has no result.
        if self.cap and not self.controller:
            faulthandler.dump_traceback_later(self.cap, exit=True, file=self.stderr)

    def pytest_runtest_logreport(self, report):
        if report.nodeid not in self.open:
            self.pytest_runtest_logstart(report.nodeid)
        case = self.open[report.nodeid]
        case.seconds += getattr(report, "duration", 0.0)
        if report.when in ("setup", "teardown"):
            case.around += getattr(report, "duration", 0.0)
        if report.when == "setup":
            case.setups, case.outcome = case.setups + 1, None
        if report.outcome not in ("passed", "failed", "skipped"):
            case.reruns += 1  # Another attempt says how the case ended.
        elif case.outcome != "failed":
            case.outcome = verdict(report, case.outcome)
        if report.outcome != "passed":
            message, case.output = told(report)
            case.message = case.message or message
        # A case that pytest left before its teardown has no verdict, unless it failed already.
        case.ended = report.when == "teardown" or case.outcome == "failed"
        case.took = clock() - case.began

    def pytest_runtest_logfinish(self, nodeid):
        # A worker of xdist may send the same case again, so it waits for the end of the session.
        if self.controller and not self.again:
            self.finish(nodeid)

    def finish(self, nodeid, runs=0):
        case = self.open.get(nodeid)
        if case is None or case.outcome is None or not case.ended:
            return
        faulthandler.cancel_dump_traceback_later()
        del self.open[nodeid]
        output = case.output if case.outcome == "failed" else ""
        self.send(
            "case", file=case.file, name=case.name, outcome=case.outcome, ms=case.seconds * 1000,
            setup_ms=case.around * 1000, attempts=max(case.setups, case.reruns + 1, runs),
            message=case.message[:MESSAGE] or None,
            output=output[:OUTPUT] or None, dropped=len(output[OUTPUT:]) or None,
        )  # fmt: skip
        self.spent[case.file] = self.spent.get(case.file, 0.0) + case.took
        self.left[case.file] = self.left.get(case.file, 1) - 1
        if not self.left[case.file]:
            self.end_file(case.file, True)

    @pytest.hookimpl(hookwrapper=True)
    def pytest_fixture_setup(self, fixturedef):
        began = clock()
        self.asked.append(0.0)
        yield
        took, name = clock() - began, fixturedef.argname
        own = took - self.asked.pop()
        if self.asked:
            self.asked[-1] += took
        before = self.fixtures.get(name, (0.0, 0))
        self.fixtures[name] = before[0] + own, before[1] + 1
        if fixturedef.scope == "session":
            self.session_fixtures.add(name)
            self.send("fixture", name=name, file=self.file, ms=took * 1000)

    def end_file(self, file, finished):
        self.modules(file)
        del self.left[file]
        fixtures, ms = self.session_fixtures & self.uses.get(file, set()), self.spent.get(file, 0.0) * 1000
        self.send("file", file=file, ms=ms, finished=finished, fixtures=sorted(fixtures))

    def modules(self, file):
        """The project's files that became modules since the last call."""
        origins = {origin(module) for module in list(sys.modules.values())} - self.origins
        self.origins |= origins
        self.report_modules(file, origins)

    def report_modules(self, file, origins):
        paths = {real(path) for path in origins if isinstance(path, str) and not path.startswith(self.prefix)}
        paths = {p for p in paths if p.startswith(self.root) and not p.startswith(self.prefix)}
        if paths:
            self.send("modules", file=file, paths=sorted(map(self.path, paths)))

    def pytest_internalerror(self, excrepr):
        self.send("fault", message="pytest stopped on an internal error: " + str(excrepr)[-MESSAGE:])

    @pytest.hookimpl(trylast=True)
    def pytest_sessionfinish(self):
        # xdist reports a case whose worker died, and never finishes it.
        for nodeid in list(self.open):
            self.finish(nodeid)
        left = sum(max(left, 1) for left in self.left.values()) + (not self.collected)
        for file in list(self.left):
            self.end_file(file, False)
        self.modules(None)
        for name, (took, times) in sorted(self.fixtures.items(), key=lambda one: -one[1][0])[:FIXTURES]:
            self.send("setup", name="the fixture `%s`" % name, ms=took * 1000, times=times)
        self.send("end", lines=self.lines, left=left)


# Only xdist workers register this module. The controller registers a Plugin instance.
previous = None


def pytest_configure(config):
    selection = config.workerinput.get("fastgate_filter")
    config._fastgate_selection = Selection(*selection) if selection is not None else None
    if previous is None:
        os.environ.pop("PYTEST_PLUGINS", None)
    else:
        os.environ["PYTEST_PLUGINS"] = previous


def pytest_ignore_collect(collection_path, config):
    # Each worker collects for itself, so one that loads every file pays for all of them again.
    chosen = config._fastgate_selection
    return True if chosen is not None and chosen.skips(collection_path) else None


@pytest.hookimpl(trylast=True)
def pytest_collection_modifyitems(config, items):
    # xdist schedules from the identical list that each worker returns after collection.
    chosen = config._fastgate_selection
    if chosen is not None:
        items[:] = [item for item in items if chosen.takes(chosen.key(item))]
        config.workeroutput["fastgate_filtered"] = True


def pytest_sessionfinish(session):
    paths = {origin(module) for module in list(sys.modules.values())}
    session.config.workeroutput["loaded_paths"] = sorted(
        p for p in paths if isinstance(p, str) and not p.startswith(sys.prefix + os.sep)
    )


def origin(module):
    try:  # A lazy module loads itself when it is asked in the usual way.
        return object.__getattribute__(module, "__dict__").get("__file__")
    except AttributeError:
        return None


def verdict(report, before):
    if hasattr(report, "wasxfail"):
        return "xfailed" if report.skipped else "xpassed"
    # A teardown that passed changes nothing.
    return before if report.when == "teardown" and report.passed else report.outcome


def told(report):
    """A report's short message, and all that a failure view needs."""
    long = report.longrepr
    text = str(long[2] if isinstance(long, tuple) else long or "")
    crash = getattr(getattr(long, "reprcrash", None), "message", None)
    sections = "".join("\n--- %s ---\n%s" % part for part in report.sections)
    return str(getattr(report, "wasxfail", None) or crash or text), text + sections


def clean(value):
    """JSON has no word for half of a surrogate pair, so it is written out."""
    if isinstance(value, str):
        return value.encode("utf-8", "backslashreplace").decode()
    return [clean(part) for part in value] if isinstance(value, list) else value
