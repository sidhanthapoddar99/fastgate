import pytest


@pytest.fixture(scope="session")
def database():
    yield 1
