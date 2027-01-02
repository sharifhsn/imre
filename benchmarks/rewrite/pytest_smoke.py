"""Copied to a temporary project for the pytest application probe."""

import pytest


@pytest.fixture
def increment():
    return 1


@pytest.mark.parametrize("n", [1, 2])
def test_add(increment, n):
    assert n + increment > n
