import time


def test_elapsed_is_positive():
    start = time.monotonic()
    assert time.monotonic() - start >= 0
