import time


def test_elapsed_is_positive():
    start = time.monotonic()
    time.sleep(0)
    assert time.monotonic() - start >= 0


def test_sleep_waits():
    start = time.monotonic()
    time.sleep(0.01)
    assert time.monotonic() - start >= 0.01
