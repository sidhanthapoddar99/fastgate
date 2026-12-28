"""Resolve Cargo membership and the local dependencies of each package."""
from collections import defaultdict
from fnmatch import fnmatchcase
from functools import cached_property
from posixpath import dirname, join, normpath, relpath

from history.gitlog import manifests


def owner(path, packages):
    folder = dirname(path)
    while folder:
        if folder in packages:
            return folder
        folder = dirname(folder)
    return "." if "." in packages else None


def matches(folder, pattern):
    parts = normpath(pattern).split("/")
    return (len(parts) == len(folder.split("/"))
            and all(fnmatchcase(a, b) for a, b in zip(folder.split("/"), parts)))


def members(state, root, manifest):
    workspace = manifest.get("workspace", {})
    result = {root} if "package" in manifest else set()
    for path in state:
        local = relpath(path, root)
        if local.startswith("../"):
            continue
        if any(matches(local, p) for p in workspace.get("members", [])):
            if not any(matches(local, p) for p in workspace.get("exclude", [])):
                result.add(path)
    return result


def dependencies(folder, doc, root, inherited):
    for scope in (doc, *doc.get("target", {}).values()):
        for section in ("dependencies", "build-dependencies", "dev-dependencies"):
            for key, dep in scope.get(section, {}).items():
                parent = folder
                if isinstance(dep, dict) and dep.get("workspace"):
                    if key not in inherited:
                        raise ValueError("unresolved workspace dependency")
                    parent, dep = root, inherited[key]
                if isinstance(dep, dict) and "path" in dep:
                    yield normpath(join(parent, dep["path"])), section == "dev-dependencies"


def closure(start, edges):
    seen = set()
    todo = list(start)
    while todo:
        node = todo.pop()
        if node not in seen:
            seen.add(node)
            todo.extend(edges.get(node, ()))
    return seen


class Workspace:
    def __init__(self, root, state, read):
        manifest = read(state[root])
        inherited = manifest.get("workspace", {}).get("dependencies", {})
        self.root = root
        self.names = {}
        self.reverse = defaultdict(set)
        self.dev = defaultdict(set)
        edges = defaultdict(set)
        todo = sorted(members(state, root, manifest))
        while todo:
            folder = todo.pop()
            if folder in self.names:
                continue
            if folder not in state:
                raise ValueError("local Cargo dependency outside the available history")
            doc = read(state[folder])
            if not doc.get("package", {}).get("name"):
                raise ValueError("workspace member without a package name")
            self.names[folder] = doc["package"]["name"]
            for target, dev in dependencies(folder, doc, root, inherited):
                (self.dev if dev else self.reverse)[target].add(folder)
                edges[folder].add(target)
                todo.append(target)
        if not self.names or len(set(self.names.values())) != len(self.names):
            raise ValueError("need a workspace with unique package names")
        self.inputs = {p: sorted(closure([p], edges)) for p in self.names}

    def edits(self, files):
        changed = set()
        for path in files:
            if path in self.settings:
                return set(self.names)
            if path.endswith((".rs", "/Cargo.toml")) or path == "Cargo.toml":
                folder = owner(path, self.names)
                if folder:
                    changed.add(folder)
        reached = closure(changed, self.reverse)
        # A changed dev dependency rebuilds tests of its immediate consumers.
        return reached | {test for p in reached for test in self.dev.get(p, ())}

    @cached_property
    def settings(self):
        return {normpath(join(self.root, path)) for path in (
            "Cargo.toml", "Cargo.lock", ".cargo/config", ".cargo/config.toml",
            "rust-toolchain", "rust-toolchain.toml")}


def workspaces(repo, graph, root):
    states, read = manifests(repo, graph)
    cache = {}
    roots = {}
    for oid, state in states.items():
        if root not in state:
            continue
        key = tuple(sorted(state.items()))
        if key not in cache:
            cache[key] = Workspace(root, state, read)
        roots[oid] = cache[key]
    if not roots:
        raise ValueError("no Cargo.toml at this root. Set --workspace relative to the repo")
    return roots
