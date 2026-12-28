"""Ruff miss prices from matched builds. Never use these to judge a pass."""
from collections import Counter


class Misses:
    def __init__(self):
        self.stats = Counter(pressure_program=0, pressure_note=0, restart_program=0, restart_note=0,
                             extra_gb=0, seconds=0, program_core_seconds=0, note_core_upper=0)
        self.notes = {}
        self.programs = {}

    def return_to(self, turn, picked):
        if turn.tree in self.programs:
            cause, gb = self.programs.pop(turn.tree)
            self.program_loss(cause, gb, turn.wide)
        touched = Counter()
        for name in turn.edit.active:
            cause = self.notes.pop((turn.tree, name), None)
            if cause:
                size = turn.edit.names[name]
                touched[cause] += size.kept
                if name not in picked:
                    self.stats["extra_gb"] += max(0, size.kept - size.writes)
        if touched:
            total = sum(turn.edit.names[k].kept for k in sorted(turn.edit.active))
            for cause, lost in touched.items():
                self.note_loss(cause, lost / total, turn.wide)

    def program_loss(self, cause, gb, wide):
        fraction = min(1, gb / 1.515597576)
        # Only the extra writes over the normal edit. Restore missing outputs
        # on disk so their space is never counted a second time in RAM.
        seconds, cpu, writes = ((6.407, 2.151, .052781056) if wide
                                else (14.550, 45.218, 3.564130304))
        self.stats[cause + "_program"] += 1
        self.stats["extra_gb"] += writes * fraction
        self.stats["seconds"] += seconds * fraction
        self.stats["program_core_seconds"] += cpu * fraction

    def note_loss(self, cause, fraction, wide):
        self.stats[cause + "_note"] += 1
        # A single cold leaf was quicker. Give it no speed credit.
        self.stats["seconds"] += (96.3934 - 20.4877 if wide else 0) * fraction
        # No CPU counter was collected for these builds. Bound CPU time by
        # the full observed runtime on all sixteen assigned cores.
        self.stats["note_core_upper"] += 16 * (96.3934 if wide else .3307)
