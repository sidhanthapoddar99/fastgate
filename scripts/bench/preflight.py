"""Refuse a bad config: before any checkout is made, and once more before the first sample."""

from adapter import config_files

MAIN = ".fastgate/fastgate.yaml"


def layout(root):
    """Prove that a config has its files. Python's standard library reads no YAML, so fastgate's own loader
    proves the rest in installed()."""
    held = config_files(root)
    if MAIN not in held:
        raise ValueError(f"{root}: no {MAIN}")
    if not any(path.startswith(".fastgate/boundaries/") for path in held):
        raise ValueError(f"{root}: no boundaries")


def installed(checkout, run):
    """Prove the checkout's config with the fastgate that is timed. `run` starts a command as a sample does."""
    layout(checkout)
    run(checkout, ["fastgate", "config", "show"])
