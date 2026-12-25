"""The two forms of a fastgate config, and which one the fastgate on PATH reads: `toml` below 0.9.0, `yaml` from it on.

_common.sh decides and lists the files, because it also installs them; this module asks it.
"""

import functools
from pathlib import Path
import subprocess

COMMON = Path(__file__).resolve().parent / "projects/repos/_common.sh"
MAIN = {"toml": "fastgate.toml", "yaml": ".fastgate/fastgate.yaml"}


def ask(body, *arguments):
    """The lines that a helper of _common.sh prints."""
    done = subprocess.run(["bash", "-c", f'source "$1"; shift; {body}', "_", str(COMMON), *map(str, arguments)],
                          text=True, capture_output=True, check=False)
    if done.returncode:
        raise RuntimeError(done.stderr.strip() or f"{body} exited {done.returncode}")
    return done.stdout.splitlines()


def of(program):
    """The form that this fastgate reads."""
    (form,) = ask('program=$1; fastgate() { command "$program" "$@"; }; CONFIG_FORM=; config_form && echo "$CONFIG_FORM"',
                  program)
    return form


@functools.cache
def current():
    """The form that the fastgate on PATH reads. One run measures one fastgate, so it is asked once."""
    return of("fastgate")


def files(root, form):
    """The config files of a folder of configs/, or of a checkout: the path in a checkout, and the file itself."""
    pairs = (line.split("\t") for line in ask('CONFIG_FORM=$1; config_files "$2"', form, root))
    return {path: Path(root) / source for path, source in pairs}
