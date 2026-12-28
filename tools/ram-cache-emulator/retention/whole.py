"""Best-case whole-folder placement. This cannot validate a shared disk seed."""
from collections import Counter, OrderedDict
from dataclasses import dataclass
from math import isfinite

from model import G
from retention.outputs import restart_index


@dataclass(frozen=True)
class Build:
    tree: int
    start: float
    compiled: float
    finish: float
    writes: float  # build GB only
    tests: float   # always charged to disk


@dataclass(frozen=True)
class Profile:
    folder: float  # retained GB
    seed: float    # once per day
    prepare: float  # extra seconds to create the seed
    restore: float  # seconds to populate RAM
    stale: float    # additional seconds per start from the seed
    remove: float   # seconds to retire a whole folder


class Pool:
    def __init__(self, profile, budget, clear, growth):
        self.profile = profile
        self.limit = round(budget * 2**30)
        self.clear = clear
        self.growth = growth
        self.idle = OrderedDict()
        self.active = {}
        self.latest = {}
        self.stats = Counter(seed=profile.seed, tests=0, spill=0, loads=0, drops=0,
                             clears=0, spills=0, peak=0, restart_losses=0)

    def finish(self, now, last):
        # An earlier overlapping reader can outlive the generation replacing
        # it. Only the latest generation may return to the idle pool.
        done = sorted((b.finish, i) for i, b in self.active.items() if b.finish <= now)
        for _, i in done:
            b = self.active.pop(i)
            if self.latest[b.tree] != i:
                self.stats["drops"] += 1
            elif self.clear and i == last[b.tree]:
                self.stats["clears"] += 1
            else:
                self.idle[b.tree] = None

    def start(self, i, build):
        profile = self.profile
        self.latest[build.tree] = i
        self.stats["tests"] += build.tests
        # Each running generation holds the full folder through testing.
        # Reserve replacement output only while the compiler is active.
        extra = build.writes + sum(b.writes for b in self.active.values() if b.compiled > build.start)
        needed = (len(self.active) + 1) * profile.folder + self.growth * extra
        hit = build.tree in self.idle
        self.idle.pop(build.tree, None)
        if round(needed * 1e9) > self.limit:
            self.stats["drops"] += int(hit)
            self.stats["spills"] += 1
            self.stats["spill"] += build.writes
            return
        while round((needed + len(self.idle) * profile.folder) * 1e9) > self.limit:
            self.idle.popitem(last=False)
            self.stats["drops"] += 1
        self.stats["loads"] += int(not hit)
        self.active[i] = build
        self.stats["peak"] = max(self.stats["peak"], (needed + len(self.idle) * profile.folder) / G)

    def result(self):
        p, s = self.profile, self.stats
        s["gb"] = s["seed"] + s["tests"] + s["spill"]
        s["seconds"] = (p.prepare + p.restore * s["loads"] + p.stale * (s["loads"] + s["spills"])
                        + p.remove * (s["drops"] + s["clears"]))
        return s


def whole_day(builds, profile, budget, clear=True, growth=1, restart=True):
    """Replay ordered intervals, with a fresh daily seed and an optional restart."""
    if profile.folder <= 0 or not all(isfinite(n) and n >= 0 for n in vars(profile).values()):
        raise ValueError("need a positive folder and finite nonnegative prices")
    if not builds or not isfinite(budget) or budget <= 0 or not 0 <= growth <= 1:
        raise ValueError("need builds, a positive cache budget and a growth fraction in [0, 1]")
    pool = Pool(profile, budget, clear, growth)
    middle = restart_index(builds) if restart else None
    last = {b.tree: i for i, b in enumerate(builds)}
    for i, b in enumerate(builds):
        if (not all(isfinite(n) for n in (b.start, b.compiled, b.finish, b.writes, b.tests))
                or not b.start <= b.compiled <= b.finish or b.start == b.finish
                or (i and b.start < builds[i - 1].start) or min(b.writes, b.tests) < 0):
            raise ValueError("invalid or unsorted build")
        pool.finish(b.start, last)
        if i == middle:
            pool.stats["restart_losses"] += len(pool.idle)
            pool.idle.clear()
        pool.start(i, b)
    pool.finish(float("inf"), last)
    return pool.result()
