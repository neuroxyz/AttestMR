import pytest
from app.vat import vat_breakdown

def test_standard():
    assert vat_breakdown(10000, "standard") == (10000, 1500, 11500)

def test_food_rounding_half_up():
    assert vat_breakdown(10, "food") == (10, 1, 11)

def test_medicine_zero():
    assert vat_breakdown(999, "medicine") == (999, 0, 999)

@pytest.mark.parametrize("p,c", [(-1, "food"), (100, "luxury")])
def test_invalid(p, c):
    with pytest.raises(ValueError):
        vat_breakdown(p, c)
