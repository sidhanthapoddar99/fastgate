import os
from pathlib import Path

import pytest

started = Path(os.environ["FASTGATE_JUNIT"]).with_suffix(".started")


def first_worker():
    return os.environ.get("PYTEST_XDIST_WORKER") == "gw0"


def test_crash():
    if first_worker():
        started.touch()
        os._exit(1)
    assert started.exists(), "the replacement must follow a crashed attempt"


# The replacement falls through to pytest's own runner, which has no retry index.
if first_worker():
    test_crash = pytest.mark.flaky(reruns=1, condition=first_worker)(test_crash)
