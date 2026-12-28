"""Track the difference between each worktree's disk seed and its RAM sessions."""
from collections import defaultdict
from math import isfinite


class Seeds:
    def __init__(self, price):
        if price < 0 or not isfinite(price):
            raise ValueError("drop price must be finite and nonnegative")
        self.price = price
        self.changed = {}
        self.pending = defaultdict(dict)
        self.returns = self.rebuilt = 0
        self.overlap = 0

    def finish(self, tree, edit, picked):
        # A newer disk write replaces any earlier RAM-only edit of that name.
        # Repeated edits to one package still leave just one stale package.
        selected = set(picked)
        for name in edit.active:
            key = tree, name
            if name in selected:
                self.changed[key] = edit.rebuild_cost(name)
            else:
                self.saved(key)

    def saved(self, key):
        self.changed.pop(key, None)

    def drop(self, key):
        amount = self.changed.pop(key, None)
        if amount is not None:
            tree, name = key
            self.pending[tree][name] = amount

    def resume(self, tree, active):
        # Restoring stale packages refreshes their disk seeds. The incoming
        # edit already pays for names it builds, even on an up-to-date seed.
        stale = self.pending.pop(tree, None)
        if not stale:
            return 0
        self.returns += 1
        extra = 0
        for name, amount in stale.items():
            if name in active:
                self.overlap += amount
            else:
                self.rebuilt += 1
                extra += amount
        return self.price * extra
