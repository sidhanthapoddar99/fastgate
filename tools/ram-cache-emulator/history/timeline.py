"""Reconstruct one author's work and keep the ordered events for later replay."""
from collections import Counter, defaultdict
from dataclasses import dataclass
from heapq import heappop, heappush
from statistics import median

from history.gitlog import commits
from history.workspace import owner, workspaces


@dataclass(frozen=True)
class Change:
    start: int
    end: int
    tree: int
    versions: dict


@dataclass(frozen=True)
class Build:
    time: int
    tree: int
    packages: frozenset
    # No committed identity is known between commits.
    versions: dict | None


def lines(graph):
    # Topological order visits children first. Keep following first parents
    # before assigning new lines to the other parents of a merge.
    result = {}
    for tip in graph:
        oid = tip
        while oid in graph and oid not in result:
            result[oid] = tip
            parents = graph[oid].parents
            oid = parents[0] if parents else None
    return result


def slots(intervals):
    # A later, non-overlapping branch can reuse a warm physical worktree.
    free = []
    assigned = {}
    for line, (start, end) in sorted(intervals.items(), key=lambda pair: pair[1]):
        tree = heappop(free)[1] if free and free[0][0] <= start else len(free) + 1
        heappush(free, (end, tree))
        assigned[line] = tree
    return assigned


def allocate(graph, edits, start, lane):
    intervals, windows = {}, {}
    gaps = [c.time - graph[c.parents[0]].time for c in edits
            if c.parents and c.parents[0] in graph and c.time > graph[c.parents[0]].time]
    typical = int(median(gaps)) if gaps else 600
    for c in edits:
        parent = graph.get(c.parents[0]) if c.parents else None
        gap = c.time - parent.time if parent and c.time > parent.time else typical
        first = max(start, c.time - min(3600, gap))
        windows[c.oid] = first
        key = lane[c.oid]
        a, b = intervals.get(key, (first, c.time))
        intervals[key] = min(a, first), max(b, c.time)
    owners = slots(intervals)
    return {c.oid: (windows[c.oid], owners[lane[c.oid]]) for c in edits}, max(owners.values())


def identities(graph, spaces, wanted):
    # A common boundary and identical changed paths/blob IDs identify the
    # same tracked inputs. Distinct unknown starting trees never match.
    states, bases, tokens = {}, {}, {}
    for c in reversed(graph.values()):
        parent = c.parents[0] if c.parents else None
        bases[c.oid] = bases.get(parent, parent)
        state = states.get(parent, {}).copy()
        states[c.oid] = state
        ws = spaces.get(c.oid)
        if not ws:
            continue
        changes = defaultdict(dict)
        for path, blob in c.files.items():
            folder = None if path in ws.settings else owner(path, ws.names)
            if folder or path in ws.settings:
                changes[folder][path] = blob
        for folder, update in changes.items():
            files = dict(state.get(folder, ()))
            files.update(update)
            state[folder] = frozenset(files.items())
        if c.oid in wanted:
            def key(folder):
                value = state.get(folder)
                return tokens.setdefault(value, len(tokens))
            yield c, {ws.names[p]: (bases[c.oid], key(None), tuple(
                (q, key(q)) for q in ws.inputs[p])) for p in sorted(wanted[c.oid])}


def trace(repo, rev, root, start, end, author=None):
    graph = commits(repo, rev, start, end)
    spaces = workspaces(repo, graph, root)
    touched = {oid: ws.edits(graph[oid].files) for oid, ws in spaces.items()
               if len(graph[oid].parents) < 2}
    authors = Counter(graph[oid].author for oid, reached in touched.items() if reached)
    if not authors:
        raise ValueError("no Rust edits in this window")
    chosen = author.encode() if author else authors.most_common(1)[0][0]
    wanted = {oid: reached for oid, reached in touched.items()
              if reached and graph[oid].author == chosen}
    if not wanted:
        raise ValueError("no Rust edits for this author")
    edits = [graph[oid] for oid in wanted]
    lanes = lines(graph)
    allocated, count = allocate(graph, edits, start, lanes)
    changes = [Change(allocated[c.oid][0], c.time, allocated[c.oid][1], versions)
               for c, versions in identities(graph, spaces, wanted)]
    trunk = lanes[next(iter(graph))]
    info = dict(trees=count, commits=len(edits), other_authors=sum(authors.values()) - len(edits),
                lines=len({lanes[c.oid] for c in edits}),
                linear=sum(lanes[c.oid] == trunk for c in edits))
    packages = {path: name for ws in spaces.values() for path, name in ws.names.items()}
    return sorted(changes, key=lambda c: c.end), info, packages


def builds(changes, rate):
    result = []
    for i, c in enumerate(changes):
        count = round((i + 1) * rate) - round(i * rate)
        packages = frozenset(c.versions)
        for step in range(1, count + 1):
            when = c.start + (c.end - c.start) * step / count
            result.append(Build(when, c.tree, packages, c.versions if step == count else None))
    return sorted(result, key=lambda b: b.time)
