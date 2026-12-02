import os
from pathlib import Path

import pytest

started = Path(os.environ["FASTGATE_JUNIT"]).with_suffix(".started")
attempt = 0


def crash_first_worker():
    if os.environ.get("PYTEST_XDIST_WORKER") == "gw0":
        started.touch()
        os._exit(1)
    assert started.exists(), "the replacement must follow a crashed worker"


@pytest.mark.flaky(reruns=1)
def test_crash_once():
    crash_first_worker()


@pytest.mark.flaky(reruns=2)
def test_crash_and_retry():
    global attempt
    crash_first_worker()
    attempt += 1
    assert attempt == 2


@pytest.mark.flaky(reruns=3)
def test_retry_crash_and_retry():
    global attempt
    attempt += 1
    if os.environ.get("PYTEST_XDIST_WORKER") == "gw0" and attempt == 1:
        pytest.fail("first worker phase rerun")
    crash_first_worker()
    assert attempt == 2
