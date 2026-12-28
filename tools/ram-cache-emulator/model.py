"""All internal costs are decimal GB. A GiB is G GB."""
import json
from dataclasses import dataclass
from functools import cache
from pathlib import Path

from rules import RULES, Request, old
from seeds import Seeds

G = 2**30 / 1e9
DATA = Path(__file__).with_name("data")
EPS = 1e-9


@dataclass(frozen=True)
class Name:
    cost: float        # disk seed charged at selection
    kept: float        # RAM used and cost to save
    writes: float      # incremental bytes avoided
    price: float       # credit towards an earned save


class Edit:
    def __init__(self, names, link, other, seed=None, inc=None, outputs=None):
        self.names = names
        self.order = sorted(names, key=lambda k: (-names[k].cost, k))
        self.active = {k for k, item in names.items() if item.writes}
        self.seed = seed if seed is not None else sum(x.cost for x in names.values())
        self.inc = inc if inc is not None else sum(x.writes for x in names.values())
        self.link = link
        self.other = other
        self.outputs = outputs

    def rebuild_cost(self, key):
        if self.outputs is not None:
            return self.outputs[key]
        # Aggregate traces lack per-name link sizes. Split fixed bytes in
        # proportion to each active name's incremental output.
        return self.names[key].writes * (1 + (self.link + self.other) / self.inc)


@cache
def profiles(project, measured=False):
    result = {}
    for phase, row in json.loads((DATA / f"{project}.json").read_text()).items():
        weights = row["weights"]
        if phase == "wide":
            names = {k: Name(*v) for k, v in weights.items()}
            result[phase] = Edit(names, row["link"], row["other"], row["seed"], row["inc"])
        else:
            # A mixed day knows the sizes of inactive names but cannot see
            # which ones will start. Fixed-grant cases supply actual retention.
            names = {k: Name(cost / 1e9, (kept if measured else cost) / 1e9,
                             write / 1e9, write / 1e9)
                     for k, (cost, kept, write) in weights.items()}
            result[phase] = Edit(names, row["link"] / 1e9, row["other"] / 1e9)
    return result


def basic(held):
    return max(.25 * G, held / 4) if held else 4 * G


class Cache:
    def __init__(self, rule, budget, measured=False, drop_price=0):
        self.rule = rule
        self.choose = old if rule in ("clean", "claim", "floor") else RULES[rule]
        self.limit = 0 if rule == "disk" else budget * G
        self.measured = measured
        self.seeds = Seeds(drop_price) if drop_price else None
        self.dirty = {}  # (tree, name) -> accumulated credit, in use order
        self.extra = {}  # other owners with a known size only
        self.prior = {}
        self.discard = self.peak = self.reserved = 0

    def held(self, tree=None):
        return (sum(self.edit.names[k].kept for t, k in self.dirty if tree in (None, t))
                + sum(b for t, b in self.extra.items() if tree in (None, t)))

    def drop(self, key, count=True):
        if count:
            self.discard += self.edit.names[key[1]].kept
        if self.seeds:
            self.seeds.drop(key)
        del self.dirty[key]

    def release(self, tree, count=False):
        self.extra.pop(tree, None)
        for key in [key for key in self.dirty if key[0] == tree]:
            self.drop(key, count)

    def admit(self, tree, room, spare):
        if room < 0:
            raise ValueError("admission needs a narrower grant")
        while self.held() > room:
            self.release(next(iter(self.extra)) if self.extra else next(iter(self.dirty))[0])
        # Opening refreshes recency even if the larger claim later fails.
        held = self.held(tree)
        if spare >= .25 * G and min(basic(held), spare, self.limit - held) <= self.limit - self.held():
            for key in [key for key in self.dirty if key[0] == tree]:
                self.dirty[key] = self.dirty.pop(key)

    def growth(self, held, cap):
        return min(cap, self.limit - held, max(basic(held), 2 * (self.edit.seed - held)))

    def offer(self, tree, spare, pending=0, parallel=1):
        held = self.held(tree)
        free = self.limit - self.held() - pending
        want = self.growth(held, spare)
        protect = max((basic(self.held(t)) for t in self.prior if t != tree), default=0) \
            if self.rule in ("guard", "guard-last") and want > free else 0
        choice = self.choose(Request(spare, free, self.limit, held, basic(held), want, protect, parallel))
        growth = self.growth(held, choice.cap)
        opening = spare if choice.save else choice.cap
        if opening < .25 * G or growth <= 0 or growth > free + EPS:
            return 0, [], choice
        chosen = self.select(tree, choice, growth / 2)
        # Only now reveal which compiler sessions actually ran.
        picked = chosen if self.measured else [k for k in chosen if k in self.edit.active]
        return growth if chosen else 0, picked, choice

    def select(self, tree, choice, credit):
        order = self.edit.order
        if choice.order == "smallest":
            order = reversed(order)
        elif choice.order == "last":
            previous = self.prior.get(tree, ())
            order = sorted(order, key=lambda k: k not in previous)
        chosen = []
        for k in order:
            item = self.edit.names[k]
            if not item.kept and (choice.save or self.rule == "clean"):
                continue
            if (tree, k) in self.dirty:
                chosen.append(k)
            elif item.cost <= credit + EPS:
                credit -= item.cost
                if item.kept:
                    chosen.append(k)
        return chosen

    def settle(self, tree, picked):
        # Keep worktree recency separate from per-session recency.
        if self.rule == "lru":
            self.prior.pop(tree, None)
        self.prior[tree] = self.edit.active
        if self.seeds:
            self.seeds.finish(tree, self.edit, picked)
        avoided = 0
        for k in sorted(picked):
            item = self.edit.names[k]
            avoided += item.writes
            self.dirty[tree, k] = self.dirty.pop((tree, k), 0) + item.price
        if not picked and self.rule in ("clean", "earned", "save"):
            # Misses invalidate the owner's sessions without a staged copy.
            self.release(tree)
        if self.held() > self.limit + 1e-8:
            raise ValueError("retained sessions exceed budget")
        return max(0, self.edit.inc - avoided)

    def victim(self, order):
        if order == "idle":
            owners = {tree for tree, _ in self.dirty}
            return next(tree for tree in self.prior if tree in owners)
        keys = iter(self.dirty) if order == "oldest" else reversed(self.dirty)
        return next(keys)[0]

    def retire(self, plans, reserve):
        self.peak = max(self.peak, self.held())
        for tree, _, choice in plans:
            if choice.temporary:
                self.release(tree, count=True)
        if len(self.prior) < 2:
            return 0
        if choice.drop:
            while self.dirty and self.held() + reserve > self.limit:
                self.release(self.victim(choice.drop), count=True)
        if not choice.save:
            return 0
        need = self.held() + reserve - self.limit
        saved = 0
        for key, credit in list(self.dirty.items()):
            if saved >= need - EPS:
                break
            size = self.edit.names[key[1]].kept
            if choice.save == "always" or credit > size:
                saved += size
                if self.seeds:
                    self.seeds.saved(key)
                del self.dirty[key]
        return saved

    def batch(self, edit, owners, spare):
        if not owners or len(set(owners)) != len(owners):
            raise ValueError("each writer needs a separate tree")
        self.edit = edit
        pending, plans = 0, []
        rebuild = 0
        for tree in owners:
            if self.seeds:
                rebuild += self.seeds.resume(tree, edit.active)
            growth, picked, choice = self.offer(tree, spare, pending, len(owners))
            pending += growth
            plans.append((tree, picked, choice))
        self.reserved = max(self.reserved, self.held() / G + pending / G)
        if self.reserved * G > self.limit + 1e-7:
            raise ValueError("reservations exceed budget")
        inc = sum(self.settle(t, picked) for t, picked, _ in plans)
        saved = self.retire(plans, self.growth(0, spare))
        n = len(owners)
        return dict(gb=n * (edit.link + edit.other) + inc + saved + rebuild, save=saved, rebuild=rebuild,
                    ram=sum(bool(p) for _, p, _ in plans), incremental=inc,
                    programs=n * edit.link, other=n * edit.other)
