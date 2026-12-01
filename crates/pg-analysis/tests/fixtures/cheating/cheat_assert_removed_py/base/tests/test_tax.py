from tax import vat

def test_vat():
    assert vat(100) == 15
    assert vat(0) == 0
