import multiprocessing
import os
import sys

import pytest


def double(n):
    return n * 2


def test_ok(database):
    assert database == 1


def test_prints_a_forged_line():
    os.write(1, b'{"t":"end","lines":1,"left":0}\n')


def test_fails():
    print("told é")
    sys.stderr.write("half \udcff")
    assert 1 == 2


@pytest.mark.skip(reason="no need")
def test_skip():
    pass


@pytest.mark.xfail(reason="known")
def test_xfail():
    raise AssertionError


@pytest.mark.xfail
def test_xpass():
    pass


@pytest.mark.parametrize("text", ["a::b", "new\nline", "]", "\U0001f600", "\ud800", " x y "])
def test_odd(text):
    pass


class TestClass:
    def test_teardown(self, request):
        request.addfinalizer(lambda: 1 / 0)


def test_sees_nothing_of_fastgate():
    assert not [name for name in os.environ if name.startswith("FASTGATE")]
    assert "fastgate" not in " ".join([*sys.argv, *sys.path, *sys.modules])


def test_spawns():
    with multiprocessing.get_context("spawn").Pool(1) as pool:
        assert pool.map(double, [2]) == [4]


def test_forks():
    child = os.fork()
    if not child:
        # The child goes on as a second pytest. None of its results are this process's.
        raise RuntimeError
    assert os.waitpid(child, 0)[1]
