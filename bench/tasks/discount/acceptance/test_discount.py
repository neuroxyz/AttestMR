import pytest
from app.discount import order_total

def test_small_order_has_no_discount():
    assert order_total([(999, 2)], False) == 1998

def test_five_percent_from_ten_thousand():
    assert order_total([(10_000, 1)], False) == 9500

def test_ten_percent_from_fifty_thousand():
    assert order_total([(25_000, 2)], False) == 45000

def test_member_extra_after_order_discount():
    assert order_total([(10_000, 1)], True) == 9310

def test_empty_order():
    assert order_total([], True) == 0

def test_negative_is_error():
    with pytest.raises(ValueError):
        order_total([(-1, 1)], False)
