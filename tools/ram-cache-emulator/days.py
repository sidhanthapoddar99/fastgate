"""Synthetic edit streams, fixed grants and an eight-CPU host."""
import random
from collections import Counter

from model import Cache, G, profiles

KINDS = ("small", "shared", "mixed", "burst", "hot", "random", "switch")
PEAK = {"fastgate": (14809923584, 13656522752), "ruff": (12280295424, 11750432768)}
# Initial width, disk peak with file cache, process only (GiB).
COLD = {"ruff": (8, 10.883, 6.525), "fastgate": (7, 12.840, 7.095)}
WARM = {"fastgate": 9146937344 / 1e9, "ruff": 8802004992 / 1e9}
NARROW = {"fastgate": (5, 9564622848), "ruff": (6, 7815847936)}


def calendar(trees, kind, edits, seed=913):
    stream = random.Random(seed)
    # Draw positions without replacement before choosing any owner. A fixed
    # stride would always put wide edits on the same few trees.
    wide = set()
    if kind in ("mixed", "burst", "hot"):
        wide = set(stream.sample(range(edits), (edits + 3) // 4))
    for turn in range(edits):
        owner = turn % trees
        if kind == "burst":
            owner = turn // 4 % trees
        elif kind == "hot" and trees > 1:
            owner = 0 if turn % 2 == 0 else 1 + (turn // 2) % (trees - 1)
        edit = kind if kind in ("small", "shared") else ("shared" if turn in wide else "small")
        if kind == "random":
            owner = stream.randrange(trees)
            edit = "shared" if stream.randrange(4) == 0 else "small"
        if kind == "switch":
            edit = "shared" if turn // trees % 2 == 0 else "small"
        yield owner + 1, edit


def fixed(cap, parallel, peaks):
    grant = min(16.8 if cap == 32 else 32, (cap - min(8, cap / 5)) / parallel, 32 / parallel) * G
    jobs = min(16 // parallel, int(grant / G / (1.5 if grant >= 15 * G else 2)))
    if not jobs:
        raise ValueError("too many writers for this grant")
    return jobs, max(0, grant - 1.25 * peaks[int(jobs <= 8)] / 1e9)


class Host:
    def __init__(self, project, ram):
        self.project = project
        self.ram = ram
        jobs, whole, process = COLD[project]
        self.peaks = {jobs: (process if ram.rule == "claim" else whole) * G}

    def capacity(self, outside, free):
        width = max(1, 8 - int(outside + .5))
        grant = min(2 * width * G, free, 4 * G + free / 2)
        compiler = grant - (1.5 * G if self.project == "fastgate" else 0)
        each = 1.5 * G if compiler >= 15 * G else 2 * G
        return grant, max(1, min(width, int(compiler / each + 1e-9)))

    def turn(self, edit, tree, demand, pressure):
        available = (29.25 - pressure) * G
        free = min(.8 * 30.73 * G, available - 1.5 * G)
        grant, self.jobs = self.capacity(demand[0], free)
        peak = self.peaks.get(self.jobs)
        spare = max(0, grant - 1.25 * peak) if peak else 0
        self.ram.edit = edit
        self.ram.admit(tree, available - grant - 1.5 * G, spare)
        row = self.ram.batch(edit, [tree], spare)
        if not row["ram"] and all(self.capacity(cpu, free)[1] == self.jobs for cpu in demand[1:]):
            protected = WARM[self.project]
            if self.ram.rule == "claim":
                protected *= 3458756608 / 9146937344
            self.peaks[self.jobs] = max(peak or 0, protected)
        return row


def totals(ram, rows):
    result = Counter()
    for row in rows:
        result.update(row)
    if ram.seeds:
        result.update(returns=ram.seeds.returns, rebuilt=ram.seeds.rebuilt, overlap=ram.seeds.overlap)
    return dict(**result, held=ram.held() / G, peak=ram.peak / G,
                reserved=ram.reserved, discard=ram.discard)


def day(rule, project, cap, trees, kind, parallel, edits, stress=None, seed=913, drop_price=0):
    if min(trees, parallel, edits) < 1 or parallel > trees:
        raise ValueError("use positive counts and at least one tree per writer")
    if parallel > 1 and (kind not in ("shared", "small") or stress):
        raise ValueError("simultaneous writers need like edits and fixed grants")
    if stress and cap != 32:
        raise ValueError("the pressure samples need a 32 GiB host")
    shapes = profiles(project)
    ram = Cache(rule, cap / 4, drop_price=drop_price)
    jobs, spare = fixed(cap, parallel, PEAK[project])
    if stress:
        host = Host(project, ram)
        width, peak = NARROW[project]
        host.peaks[width] = peak / 1e9
    visits = list(calendar(trees, kind, edits, seed))

    def rows():
        for i in range(0, edits, parallel):
            edit = shapes[visits[i][1]]
            if stress:
                busy = stress == "held" or stress == "change" and edits // 3 <= i < edits * 2 // 3
                yield host.turn(edit, visits[i][0], [0], 10 if busy else 0)
            else:
                yield ram.batch(edit, [t for t, _ in visits[i:i + parallel]], spare)

    result = totals(ram, rows())
    return dict(project=project, cap=cap, trees=trees, kind=f"{stress}-{kind}" if stress else kind,
                parallel=parallel, jobs=host.jobs if stress else jobs, edits=edits,
                rule=rule, seed=seed, drop_price=drop_price, **result)
