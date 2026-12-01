from src.tax import compute_tax

def test_tax_on_large_order():
    assert compute_tax(11000) == 1375
