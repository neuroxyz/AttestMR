import pytest
from app.rate_limiter import RateLimiter

def test_limit_per_window():
    r = RateLimiter(2, 10)
    assert [r.allow("a", 1), r.allow("a", 2), r.allow("a", 3)] == [True, True, False]

def test_new_window_resets():
    r = RateLimiter(1, 10)
    r.allow("a", 9.5)
    assert r.allow("a", 10) is True

def test_clients_independent():
    r = RateLimiter(1, 60)
    r.allow("a", 0)
    assert r.allow("b", 0) is True

def test_invalid_config():
    with pytest.raises(ValueError):
        RateLimiter(0, 10)
