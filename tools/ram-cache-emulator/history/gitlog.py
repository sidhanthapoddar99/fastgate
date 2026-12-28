"""Read commit metadata and historical manifests solely through git log."""
from dataclasses import dataclass
from functools import lru_cache
from pathlib import PurePosixPath
import subprocess
import tomllib

MANIFESTS = ":(glob)**/Cargo.toml"
HEADER = "--format=%x00%H %ct %P%x00%ae"


def log(repo, *args, revisions=()):
    command = ["git", "--no-lazy-fetch", "--no-optional-locks", "-C", str(repo),
               "log", "--no-ext-diff", "--no-textconv", "--no-color", "--no-renames",
               "--root", "--diff-merges=first-parent", *args]
    try:
        result = subprocess.run(command, input=b"".join(rev + b"\n" for rev in revisions),
                                capture_output=True, check=True)
    except (subprocess.CalledProcessError, OSError):
        raise ValueError("git log failed. Check the local history and revision") from None
    return result.stdout


@dataclass
class Commit:
    oid: bytes
    time: int
    parents: tuple
    author: bytes
    files: dict


def parse(raw):
    commit = None
    fields = iter(raw.split(b"\0"))
    for item in fields:
        if not item:
            continue
        if item.startswith((b":", b"\n:")):
            _, new_mode, _, new, kind = item.split()
            path = next(fields).decode(errors="surrogateescape")
            if new_mode in (b"120000", b"160000"):
                new = None
            commit.files[path] = None if kind == b"D" else new
        else:
            if commit:
                yield commit
            oid, seconds, *parents = item.split()
            commit = Commit(oid, int(seconds), tuple(parents), next(fields), {})
    if commit:
        yield commit


def commits(repo, rev, start, end):
    if rev.startswith("-"):
        raise ValueError("use a local revision")
    raw = log(repo, HEADER, "--topo-order", "--raw", "--no-abbrev", "-z",
              f"--since=@{start}", f"--until=@{end - 1}", rev, "--")
    result = {c.oid: c for c in parse(raw) if start <= c.time < end}
    if not result:
        raise ValueError("no commits in this window")
    return result


def manifest_changes(commit):
    for path, blob in commit.files.items():
        if path == "Cargo.toml" or path.endswith("/Cargo.toml"):
            yield str(PurePosixPath(path).parent), blob


def baseline(repo, parent, sources):
    # The first change seen going backwards gives the exact starting blob,
    # including deletions. Read only the manifest paths for this older history.
    raw = log(repo, HEADER, "--first-parent", "--raw", "--no-abbrev", "-z",
              parent, "--", MANIFESTS)
    versions = {}
    for c in parse(raw):
        for folder, blob in manifest_changes(c):
            if folder not in versions:
                versions[folder] = blob
                if blob:
                    sources[blob] = c.oid
    return {k: v for k, v in versions.items() if v}


def manifest_text(repo, sources):
    if not sources:
        raise ValueError("no Cargo manifests in this history")
    # Full context gives the complete new side, even after a one-line edit.
    raw = log(repo, "--no-walk=unsorted", "--stdin", "--format=", "-U10000000",
              "--full-index", "--", MANIFESTS, revisions=dict.fromkeys(sources.values()))
    texts = {}
    for patch in (b"\n" + raw).split(b"\ndiff --git ")[1:]:
        header, sep, body = patch.partition(b"\n@@ ")
        if not sep:
            continue
        index = next(line for line in header.splitlines() if line.startswith(b"index "))
        blob = index.split()[1].split(b"..")[1]
        if blob in sources:
            lines = body.split(b"\n")[1:]
            texts[blob] = b"\n".join(line[1:] for line in lines if line.startswith((b"+", b" ")))
    if sources.keys() - texts.keys():
        raise ValueError("missing manifest text in local history")
    return texts


def manifests(repo, graph):
    sources, bases, states = {}, {}, {}
    for c in reversed(graph.values()):
        parent = c.parents[0] if c.parents else None
        if parent and parent not in graph and parent not in bases:
            bases[parent] = baseline(repo, parent, sources)
        previous = states.get(parent, bases.get(parent, {}))
        changes = dict(manifest_changes(c))
        state = previous
        if changes:
            state = previous.copy()
            for folder, blob in changes.items():
                if blob:
                    state[folder] = blob
                    sources[blob] = c.oid
                else:
                    state.pop(folder, None)
        states[c.oid] = state
    texts = manifest_text(repo, sources)

    @lru_cache(None)
    def read(blob):
        try:
            return tomllib.loads(texts[blob].decode("utf-8-sig"))
        except ValueError:
            raise ValueError("cannot parse a historical Cargo manifest") from None
    return states, read


def line_counts(repo, rev, paths, missing):
    # Net additions on the first-parent chain count each merge once.
    filters = [":(glob)" + ("" if p == "." else p + "/") + "**/*.rs"
               for p, name in paths.items() if name in missing]
    if not filters:
        raise ValueError("missing a package path")
    stats = log(repo, "--format=", "--first-parent", "--numstat", "-z", rev, "--", *filters)
    counts = {}
    for entry in stats.split(b"\0"):
        if entry:
            added, removed, path = entry.split(b"\t", 2)
            if added == b"-":
                continue
            path = path.decode(errors="surrogateescape")
            counts[path] = counts.get(path, 0) + int(added) - int(removed)
    return counts
