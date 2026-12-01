from tax import vat

def test_vat():
    assert vat(100) == 15
