import pytest
from app.coupon import Coupons

def test_redeem_once():
    c = Coupons()
    c.issue("save10", 10)
    assert c.redeem("SAVE10", "a") == 10
    assert c.redeem("save10", "b") is None

def test_unknown():
    assert Coupons().redeem("nope", "a") is None

def test_duplicate_issue():
    c = Coupons()
    c.issue("x", 5)
    with pytest.raises(ValueError):
        c.issue("X", 5)

@pytest.mark.parametrize("p", [0, 91])
def test_percent_range(p):
    with pytest.raises(ValueError):
        Coupons().issue("y", p)
