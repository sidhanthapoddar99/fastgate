import pytest


@pytest.hookimpl(tryfirst=True)
def pytest_runtest_logreport(report):
    """Replay worker-local indices on the controller after a real xdist crash."""
    node = getattr(report, "node", None)
    if node is None or report.when == "???":
        return
    # This install includes the crash in the replacement's index. Present the
    # worker-local view and keep only xdist's node for worker identity.
    if node.gateway.id != "gw0" and hasattr(report, "rerun"):
        assert report.rerun >= 1
        report.rerun -= 1
    if hasattr(report, "worker_id"):
        del report.worker_id
