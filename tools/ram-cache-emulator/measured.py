"""Score write totals. The observed GB never feed a placement decision."""
import json
import math

from days import Host, PEAK, fixed
from model import Cache, DATA, G, profiles

ROTATION = [1, 2, 3, 4, 1]


def direct_cases(data):
    edit = profiles("ruff", measured=True)["wide"]
    for name, trials in data.items():
        cap = int(name.split("-")[1])
        _, spare = fixed(cap, 1, PEAK["ruff"])
        for rule, budget, observed in trials:
            ram = Cache(rule, budget, measured=True)
            gb = sum(ram.batch(edit, [tree], spare)["gb"] for tree in ROTATION)
            yield name, rule + str(budget), observed, gb, rule == "old"


def host_cases(data):
    for key, phases in data.items():
        project, rule = key.split("-")
        edit = profiles(project, measured=True)["wide"]
        host = Host(project, Cache(rule, 8, measured=True))
        for i, (kind, demand, observed) in enumerate(phases):
            if kind in ("b", "forced"):
                host.ram = Cache(rule, 8, measured=True)
            if kind == "forced":
                host.ram.extra = {t: 2 * G for t in range(1, 5)}
            pressure = 10 if kind in ("load", "forced") else 0
            trees = [1] * 5 if kind == "b" else ROTATION
            gb = sum(host.turn(edit, t, cpu, pressure)["gb"]
                     for t, cpu in zip(trees, demand, strict=True))
            if observed is not None:
                yield f"{project}-{kind}-{i}", rule, observed, gb, rule == "old"


def fixed_totals(case):
    ram = Cache(case["rule"], case["budget"], measured=True)
    edits = profiles(case["project"], measured=True)
    totals = {}
    for i, (phase, jobs, grant, score) in enumerate(case["turns"]):
        if i == 0 and case["prior"]:
            # Reconstruct an unknown starting set largest first by its footprint.
            ram.edit = edits[phase]
            ram.extra = {int(k): v / 1e9 for k, v in case["prior"].items() if k != "1"}
            amount = case["prior"]["1"] / 1e9
            if amount:
                ram.settle(1, ram.offer(1, 2 * amount)[1])
        peak = case["peaks"].get(str(jobs))
        spare = max(0, grant * G - 1.25 * (peak / 1e9)) if peak else 0
        row = ram.batch(edits[phase], [1], spare)
        if score:
            totals.setdefault(phase, []).append(row["gb"])
    return {key: sum(values) for key, values in totals.items()}


def cases():
    data = json.loads((DATA / "cases.json").read_text())
    yield from direct_cases(data["direct"])
    yield from host_cases(data["host"])
    pairs = {}
    for case in data["grants"]:
        for phase, gb in fixed_totals(case).items():
            name = case["name"]
            if name == case["project"]:
                name += "-" + phase
            pairs.setdefault(name, []).append((case["arm"], gb))
    for name, measured in data["measured"].items():
        for i, ((arm, gb), observed) in enumerate(zip(pairs[name], measured, strict=True)):
            yield name, arm, observed, gb, i == 0


def check(rows):
    rows = list(rows)
    refs = {name: (actual, model) for name, _, actual, model, ref in rows if ref}
    for name, arm, actual, model, ref in rows:
        base, prediction = refs[name]
        delta = actual - base
        clear = not ref and abs(delta) > .1 * base + 1e-12
        order = not clear or delta * (model - prediction) > 0
        limit = .03 if actual < .3 else .1 * actual
        ok = math.isfinite(model) and abs(model - actual) <= limit + 1e-12 and order
        yield dict(case=name, arm=arm, measured=actual, gb=model, ok=ok,
                   order=("pass" if order else "fail") if clear else "ref" if ref else "tie")
