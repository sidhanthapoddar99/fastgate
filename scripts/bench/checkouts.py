"""The checkouts that samples run in: one per tool, the new worktrees, and the edits made to them."""

from pathlib import Path
import shlex
import subprocess
import time

from adapter import LAB, adapter_call, adapter_value, git, tool_dir, tool_home
import broken
import jobs
from jobs import limited_adapter, log


def setup_repo(repo, tools):
    src = LAB / "src" / repo
    url, commit = adapter_value(repo, '"$URL" "$COMMIT"')
    if not src.exists():
        if url.startswith("local:"):
            raise RuntimeError(f"{repo}: the local source {src} is missing")
        subprocess.run(["git", "clone", "--filter=blob:none", url, str(src)], check=True)
    subprocess.run(["git", "-C", str(src), "checkout", "--detach", commit], check=True)
    subprocess.run(["git", "-C", str(src), "worktree", "prune"], check=True)
    for tool in tools:
        checkout = tool_dir(repo, tool)
        tool_home(repo, tool).mkdir(parents=True, exist_ok=True)
        if not checkout.exists():
            checkout.parent.mkdir(parents=True, exist_ok=True)
            adapter_call(repo, f"if declare -F tool_checkout >/dev/null; then "
                               f"tool_checkout {tool} {shlex.quote(str(src))} {shlex.quote(str(checkout))}; "
                               f"else git -C {shlex.quote(str(src))} worktree add --detach "
                               f"{shlex.quote(str(checkout))} {commit}; fi")
        started = time.monotonic()
        code = limited_adapter(repo, f"tool_env {tool} {shlex.quote(str(tool_home(repo, tool)))}; "
                                     f"repo_setup {shlex.quote(str(checkout))} {tool}", "setup", f"setup-{tool}", checkout)
        log("setup", repo=repo, tool=tool, exit=code, seconds=round(time.monotonic() - started, 1))
        if code:
            jobs.BLOCK.drop(tool, f"its set-up failed with exit {code}; see {repo}/_logs/setup-{tool}.log")
        elif faults := broken.faults(repo, checkout):
            raise RuntimeError("; ".join(faults))


def git_status(checkout):
    return git(checkout, "status", "--porcelain")


def edit_file(repo, checkout, which, note, code=None):
    """Append this sample's line to LEAF or SHARED: a comment, or with `code` the adapter's CODE_EDIT, so
    that the build output changes. LEAF_CODE_EDIT and SHARED_CODE_EDIT replace it for one file. DOCS gets
    a plain line, because a page is text that no build reads."""
    if which == "DOCS":
        (rel,) = adapter_value(repo, '"${DOCS:?the adapter sets no DOCS}"')
        return broken.append(Path(checkout) / rel, f"fastgate benchmark {note}")
    code = jobs.BLOCK.as_user if code is None else code
    if not code:
        rel, comment = adapter_value(repo, f'"${which}" "$COMMENT"')
        return broken.append(Path(checkout) / rel, f"{comment} fastgate benchmark {note}")
    rel, line = adapter_value(repo, f'"${which}" "${{{which}_CODE_EDIT:-${{CODE_EDIT:?the adapter sets no CODE_EDIT}}}}"')
    if "{note}" not in line:
        raise RuntimeError(f"{repo}: CODE_EDIT has no {{note}}, so every sample would build the same code")
    return broken.append(Path(checkout) / rel, line.replace("{note}", f"fastgate benchmark {note}"))


def new_worktree(repo, tool, name):
    path = LAB / "wt" / repo / tool / name
    path.parent.mkdir(parents=True, exist_ok=True)
    source = tool_dir(repo, tool)
    if path.exists():  # left by an earlier, interrupted run
        cleanup_worktrees(repo, [path])
        if path.exists():
            raise RuntimeError(f"cleanup left the old worktree at {path}")
    body = (f"if declare -F worktree_create >/dev/null; then "
            f"worktree_create {shlex.quote(str(source))} {shlex.quote(str(path))}; "
            f"else git -C {shlex.quote(str(source))} worktree add --detach "
            f"{shlex.quote(str(path))} HEAD; fi; "
            f"tool_env {tool} {shlex.quote(str(tool_home(repo, tool)))}; "
            f"worktree_setup {shlex.quote(str(path))} {tool}")
    if code := limited_adapter(repo, body, "setup", f"worktree-{tool}"):
        raise RuntimeError(f"{repo}/{tool}: the worktree {name} could not be made, exit {code}; see _logs/worktree-{tool}.log")
    return path


def cleanup_worktrees(repo, paths, sample=None):
    """Free a finished sample's worktrees: the adapter's worktree_cleanup when it has one
    to retire its services, otherwise use `git worktree remove`. Kept
    worktrees once filled a 300 GB disk: each holds a whole target folder."""
    failure = None
    for path in paths:
        where = shlex.quote(str(path))
        try:
            adapter_call(repo, f"if declare -F worktree_cleanup >/dev/null; then "
                               f"worktree_cleanup {where}; elif [[ -e {where} ]]; then "
                               f"main=$(git -C {where} rev-parse --path-format=absolute --git-common-dir); "
                               f'git -C "${{main%/.git}}" worktree remove --force {where}; fi')
        except subprocess.CalledProcessError as error:
            failure = error
    if failure:
        if sample is not None:
            jobs.quarantine(sample)
            jobs.BLOCK.drop(sample.parent.name, "worktree cleanup failed")
        raise failure
