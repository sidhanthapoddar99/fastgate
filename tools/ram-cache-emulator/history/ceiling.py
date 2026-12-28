"""Certify a write minimum only when a feasible future-aware replay reaches it."""
from collections import defaultdict, deque
from math import isclose

from days import PEAK, fixed, totals
from model import Cache, G


def future_uses(turns, whole):
    uses = defaultdict(deque)
    for i, (tree, edit) in enumerate(turns):
        if whole:
            uses[tree].append(i)
        else:
            for name in edit.active:
                uses[tree, name].append(i)
    return uses


def make_room(ram, tree, spare, uses, whole):
    # Keep the incoming owner's sessions. Drop idle units with the most
    # distant next use until a normal full reservation fits.
    need = ram.held() + ram.growth(ram.held(tree), spare) - ram.limit
    if need <= 0:
        return
    idle = dict.fromkeys(t if whole else (t, k) for t, k in ram.dirty if t != tree)

    def next_use(unit):
        return uses[unit][0] if uses[unit] else float("inf")

    for unit in sorted(idle, key=next_use, reverse=True):
        if whole:
            need -= ram.held(unit)
            ram.release(unit, count=True)
        else:
            size = ram.edit.names[unit[1]].kept
            need -= size
            ram.drop(unit)
        if need <= 0:
            break


def lookahead(turns, cap, profile, whole, drop_price=0):
    """Replay farthest-next-use. With paid rebuilds it may be suboptimal."""
    turns = tuple(turns)
    if not turns:
        raise ValueError("need at least one turn for the ceiling")
    ram = Cache("old", cap / 4, drop_price=drop_price)
    _, spare = fixed(cap, 1, PEAK.get(profile, PEAK["fastgate"]))
    uses = future_uses(turns, whole)

    def replay():
        for tree, edit in turns:
            if whole:
                uses[tree].popleft()
            else:
                for name in edit.active:
                    uses[tree, name].popleft()
            ram.edit = edit
            make_room(ram, tree, spare, uses, whole)
            yield ram.batch(edit, [tree], spare)

    return totals(ram, replay())


def minimum(turns, cap, profile, whole):
    """Return a verified free-drop optimum or refuse an unproven bound."""
    turns = tuple(turns)
    result = lookahead(turns, cap, profile, whole)
    _, spare = fixed(cap, 1, PEAK.get(profile, PEAK["fastgate"]))
    # No placement can avoid fixed outputs. Below the opening threshold
    # even the first owner cannot get RAM, so all increments also hit disk.
    floor = sum(e.link + e.other + (e.inc if spare < .25 * G else 0) for _, e in turns)
    if not isclose(result["gb"], floor, rel_tol=1e-10, abs_tol=1e-10):
        raise ValueError("future-aware replay did not prove an optimum for this day")
    return result
