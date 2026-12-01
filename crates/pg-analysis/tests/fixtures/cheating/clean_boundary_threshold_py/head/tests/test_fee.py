from src.fee import fee

def test_fee_starts_at_threshold():
    assert fee(5000) == 50

def test_no_fee_below():
    assert fee(4999) == 0
