"""Placement decisions see only the reservation, seed and past activity."""
from dataclasses import dataclass, replace

RULES = {}


@dataclass(frozen=True)
class Request:
    spare: float
    free: float
    limit: float
    held: float
    basic: float
    want: float
    protect: float
    parallel: int


@dataclass(frozen=True)
class Choice:
    cap: float
    order: str = "largest"
    temporary: bool = False
    drop: str = ""
    save: str = ""


def rule(function):
    RULES[function.__name__.replace("_", "-")] = function
    return function


@rule
def old(req):
    return Choice(req.spare)


@rule
def disk(req):
    return Choice(0)


@rule
def half(req):
    return Choice(min(req.spare, max(0, req.limit / 2 - req.held)))


@rule
def partial(req):
    if req.want <= req.free or (req.held and req.free < min(req.spare, req.basic)):
        return old(req)
    return Choice(min(req.spare, max(0, req.free)))


@rule
def guard(req):
    if req.want <= req.free:
        return old(req)
    return partial(replace(req, free=max(0, req.free - req.protect)))


@rule
def scratch(req):
    if req.held or req.want <= req.free:
        return old(req)
    return replace(partial(req), temporary=True)


@rule
def opening(req):
    if req.held or req.want <= req.free:
        return old(req)
    start = min(req.basic, req.spare, req.limit)
    return Choice(start if req.free >= start else 0, temporary=True)


@rule
def roll(req):
    return Choice(req.spare, drop="oldest")


@rule
def lru(req):
    return Choice(req.spare, drop="idle")


@rule
def drop_new(req):
    return Choice(req.spare, drop="newest")


@rule
def save(req):
    return Choice(min(req.free, req.spare), save="always")


@rule
def earned(req):
    return Choice(req.spare, save="earned")


@rule
def smallest(req):
    return Choice(req.spare, order="smallest")


@rule
def last(req):
    return Choice(req.spare, order="last")


def with_last(base):
    return lambda req: replace(base(req), order="last")


def solo(base):
    return lambda req: base(req) if req.parallel == 1 else old(req)


for decision in (opening, partial, guard, scratch):
    RULES[decision.__name__ + "-last"] = with_last(decision)
for decision in (opening, last, scratch):
    RULES[decision.__name__ + "-solo"] = solo(decision)
