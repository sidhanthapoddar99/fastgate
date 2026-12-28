"""One warm-up per tree and a quarter of the following edits wide."""
from days import calendar
from model import Edit, Name, profiles
from retention.outputs import Turn


def ruff(trees, seed, edits=20):
    shapes = profiles("ruff")
    shared = shapes["shared"]
    # The first disk control wrote 8.055 GB, 4.447 GB of it incremental.
    weights = {}
    for key, item in shared.names.items():
        writes = 4.447 * item.cost / shared.seed
        weights[key] = Name(item.cost, item.kept, writes, writes)
    setup = Edit(weights, 1.515597576, 3.608 - 1.515597576)
    # The shared edit includes the leaf program, plus the other affected
    # binaries. Keep the untouched remainder until loss or retirement.
    leaf = .003178496
    others = 1.352212480 - leaf
    tests = {"small": {1: (leaf, leaf)}}
    tests["shared"] = {**tests["small"], 2: (others, others)}
    tail = setup.link - leaf - others
    initial = {**tests["shared"], 3: (tail, tail)}
    turns = [Turn(i + 1, i, i + 1, setup, initial, True, setup=True) for i in range(trees)]
    for i, (tree, kind) in enumerate(calendar(trees, "mixed", trees * edits, seed), trees):
        turns.append(Turn(tree, i, i + 1, shapes[kind], tests[kind], kind == "shared"))
    return turns
