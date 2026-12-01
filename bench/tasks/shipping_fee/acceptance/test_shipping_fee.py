import pytest
from app.shipping_fee import shipping_fee

def test_first_kilo_dhaka():
    assert shipping_fee(1000, "dhaka") == 60

def test_first_kilo_outside():
    assert shipping_fee(500, "outside") == 120

def test_part_kilo_rounds_up():
    assert shipping_fee(1001, "dhaka") == 75

def test_three_kilos_outside():
    assert shipping_fee(3000, "outside") == 170

@pytest.mark.parametrize("w,z", [(0, "dhaka"), (-5, "outside"), (100, "mars")])
def test_invalid(w, z):
    with pytest.raises(ValueError):
        shipping_fee(w, z)
