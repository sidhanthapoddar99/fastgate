"""Replay disk writes and hold each reservation until its run finishes."""
from collections import Counter, defaultdict
from dataclasses import dataclass

from days import fixed, PEAK
from model import Cache, Edit, G
from retention.penalties import Misses


@dataclass(frozen=True)
class Turn:
    tree: int | str
    start: float
    finish: float
    edit: Edit
    tests: dict  # name -> (GB written, GB retained)
    wide: bool
    setup: bool = False
    passed: bool = True


@dataclass(frozen=True)
class Steps:
    programs: bool = False
    first: bool = False
    remove_seed: bool = False


STEPS = {"stock": Steps(), "programs": Steps(programs=True), "first": Steps(first=True),
         "remove": Steps(remove_seed=True), "both": Steps(True, True),
         "all": Steps(True, True, True)}


class Day:
    def __init__(self, cap, profile, steps, pressure=False):
        self.ram = Cache("old", cap)
        self.steps = steps
        self.pressure = pressure
        _, self.spare = fixed(128, 1, PEAK[profile])
        self.programs = defaultdict(dict)
        self.live = []  # finish, owner, outstanding reservation
        self.recent = {}
        self.only_ram = set()
        self.loss = Misses()
        self.stats = Counter(pressure_drops=0, restart_drops=0)

    def claim(self, turn):
        if turn.setup:
            if not self.steps.first:
                return 0, []
            picked = sorted(turn.edit.active)
            growth = 0
        else:
            # In the pressure experiment the cache may reclaim idle owners.
            # Keep the normal admission decision unchanged otherwise.
            reclaimable = 0
            if self.pressure:
                pinned = {t for _, t, _ in self.live} | {turn.tree}
                reclaimable = sum(self.ram.edit.names[k].kept for t, k in self.ram.dirty if t not in pinned)
            growth, picked, _ = self.ram.offer(turn.tree, self.spare, -reclaimable)
        # Account for both the old session and the complete replacement,
        # even when the normal opening claim would be smaller.
        return max(growth, sum(turn.edit.names[k].kept for k in picked)), picked

    def expire(self, now):
        self.live = [entry for entry in self.live if entry[0] > now]

    def held(self):
        return (self.ram.held() + sum(sum(group.values()) for group in self.programs.values())
                + sum(x[2] for x in self.live))

    def reboot(self):
        if self.live:
            raise ValueError("restart needs an idle gap")
        for tree in list(self.recent):
            self.evict(tree, "restart")
        self.recent.clear()

    def evict(self, tree, cause):
        group = self.programs.pop(tree, {})
        if group:
            self.loss.programs[tree] = (cause, sum(group.values()))
        keys = [key for key in self.only_ram if key[0] == tree]
        for key in keys:
            self.loss.notes[key] = cause
            self.only_ram.remove(key)
        self.ram.release(tree)
        if group or keys:
            self.stats[cause + "_drops"] += 1

    def make_room(self, turn, free, claim, wanted):
        busy = {t for _, t, _ in self.live} | {turn.tree}
        candidates = [t for t in self.recent if t not in busy]
        reclaim = {t: self.ram.held(t) + sum(self.programs.get(t, {}).values()) for t in candidates}
        possible = free + sum(reclaim.values())
        target = claim + wanted if claim + wanted <= possible else claim
        if target <= possible:
            for tree in candidates:
                if free >= target:
                    break
                self.evict(tree, "pressure")
                free += reclaim[tree]
        return free

    def place(self, turn):
        claim, picked = self.claim(turn)
        wanted = sum(kept for _, kept in turn.tests.values()) if self.steps.programs and turn.passed else 0
        free = self.ram.limit - self.held()
        # A new claim may retire only idle owners. If even those cannot
        # make room, leave them alone and build on disk.
        if self.pressure and claim + wanted > free:
            free = self.make_room(turn, free, claim, wanted)
        if claim > free:
            claim, picked = 0, []
        if claim + wanted > free:
            wanted = 0
        return claim, picked, wanted

    def update_notes(self, turn, picked):
        tree = turn.tree
        uncached = self.ram.settle(tree, picked)
        for name in turn.edit.active.difference(picked):
            self.ram.dirty.pop((tree, name), None)
            self.only_ram.discard((tree, name))
        if turn.setup or self.steps.remove_seed:
            self.only_ram.update((tree, name) for name in picked)
        return uncached

    def update_programs(self, turn, wanted):
        saved = 0
        group = self.programs[turn.tree]
        for key, (written, kept) in turn.tests.items():
            if wanted:
                group[key] = kept
                saved += written
            else:
                # Failed runs always keep a durable executable.
                group.pop(key, None)
        return saved

    def run(self, turn):
        self.expire(turn.start)
        self.ram.edit = turn.edit
        self.recent.pop(turn.tree, None)
        self.recent[turn.tree] = None
        claim, picked, wanted = self.place(turn)
        before = self.held()
        peak = before + claim + wanted
        self.stats["peak"] = max(self.stats["peak"], peak / G)
        if peak > self.ram.limit + 1e-8:
            raise ValueError("in-flight reservations exceed RAM budget")
        self.loss.return_to(turn, picked)
        uncached = self.update_notes(turn, picked)
        saved = self.update_programs(turn, wanted)
        # The reservation includes old versions which remain pinned until
        # the last overlapping reader of this worktree has finished.
        finish = max([turn.finish] + [end for end, t, _ in self.live if t == turn.tree])
        residual = peak - self.held()
        if residual < -1e-8:
            raise ValueError("unreserved output")
        self.live.append((finish, turn.tree, max(0, residual)))
        self.stats["writes"] += turn.edit.link + turn.edit.other + uncached - saved
        self.stats["program_saving"] += saved
        self.stats["incremental_saving"] += turn.edit.inc - uncached


def restart_index(turns):
    last = -1
    gaps = []
    for i, turn in enumerate(turns):
        if i and last <= turn.start:
            gaps.append(i)
        last = max(last, turn.finish)
    if not gaps:
        raise ValueError("no idle gap for a restart")
    return min(gaps, key=lambda i: abs(i - len(turns) / 2))


def replay(turns, profile, budget, steps, restart=False, pressure=False):
    if not turns or any(t.finish <= t.start for t in turns):
        raise ValueError("need positive run durations")
    if any(a.start > b.start for a, b in zip(turns, turns[1:])):
        raise ValueError("run starts must be in order")
    day = Day(budget, profile, steps, pressure)
    middle = restart_index(turns) if restart else None
    for i, turn in enumerate(turns):
        if i == middle:
            day.expire(turn.start)
            day.reboot()
        day.run(turn)
    day.stats.update(day.loss.stats)
    day.stats["gb"] = day.stats["writes"] + day.stats["extra_gb"]
    return day.stats
