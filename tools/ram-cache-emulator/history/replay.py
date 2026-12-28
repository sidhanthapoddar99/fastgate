"""Use package measurements where available, with explicit per-line estimates."""
from collections import Counter, defaultdict
from functools import lru_cache
import json

from days import PEAK, fixed, totals
from history.gitlog import line_counts
from history.workspace import owner
from model import Cache, DATA, Edit, Name


def prices(repo, rev, paths, profile, used):
    measured = json.loads((DATA / "packages.json").read_text()).get(profile, {})
    result = {k: tuple(v) for k, v in measured.items() if k in used}
    missing = used - result.keys()
    if missing:
        counts = Counter()
        for path, lines in line_counts(repo, rev, paths, missing).items():
            key = owner(path, paths)
            if key:
                counts[paths[key]] += lines
        for package in sorted(missing):
            if counts[package] <= 0:
                raise ValueError("a package lacks measured prices and Rust lines at the selected revision")
            result[package] = tuple(counts[package] * kib * 1024 for kib in (12, 8, 1, 1))
    return result, len(missing)


def shapes(prices):
    outputs = {k: sum(v[1:]) / 1e9 for k, v in prices.items()}

    @lru_cache(maxsize=256)
    def make(packages):
        if not packages or not packages <= prices.keys():
            raise ValueError("missing package price")
        names = {}
        programs = other = 0
        for key, (seed, inc, link, rest) in prices.items():
            active = key in packages
            if active:
                programs += link
                other += rest
            write = inc / 1e9 if active else 0
            names[key] = Name(seed / 1e9, seed / 1e9, write, write)
        return Edit(names, programs / 1e9, other / 1e9, outputs=outputs)
    return make


def sharing(events):
    # Count one repeat per later request, even if several other trees match.
    seen = defaultdict(set)
    hits = known = unknown = 0
    for event in events:
        if event.versions is None:
            unknown += len(event.packages)
            continue
        for package in event.packages:
            trees = seen[package, event.versions[package]]
            hits += bool(trees - {event.tree})
            known += 1
            trees.add(event.tree)
    return dict(matches=hits, known=known, unknown=unknown)


def play(turns, cap, profile, rule, drop_price=0):
    ram = Cache(rule, cap / 4, drop_price=drop_price)
    _, spare = fixed(cap, 1, PEAK.get(profile, PEAK["fastgate"]))
    return totals(ram, (ram.batch(edit, [tree], spare) for tree, edit in turns))


def compare_days(days, prices, profile, cap, rules, drop_price=0):
    make = shapes(prices)
    rules = list(dict.fromkeys(["old", *rules]))
    results = {key: dict(rule=key, gb=0, rebuild=0, wins=0, losses=0, peak=0) for key in rules}
    counts = Counter(matches=0, known=0, unknown=0)
    for events in days.values():
        turns = [(e.tree, make(e.packages)) for e in events]
        counts.update(sharing(events))
        for rule, row in results.items():
            run = play(turns, cap, profile, rule, drop_price)
            if rule == "old":
                stock = run["gb"]
            row["gb"] += run["gb"]
            row["rebuild"] += run["rebuild"]
            row["peak"] = max(row["peak"], run["peak"])
            row["wins"] += stock > 0 and run["gb"] <= .8 * stock
            row["losses"] += stock > 0 and run["gb"] >= 1.05 * stock
    return dict(days=len(days), builds=sum(map(len, days.values())), **counts,
                rows=list(results.values()))
