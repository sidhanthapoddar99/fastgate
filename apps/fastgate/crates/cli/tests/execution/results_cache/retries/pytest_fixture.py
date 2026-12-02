import pytest

attempt = 0


@pytest.mark.flaky(reruns=2)
def test_retry():
    global attempt
    attempt += 1
    assert attempt == 3


def test_clean():
    assert True
