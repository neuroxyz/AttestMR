from invoice import total

def test_total():
    assert total([10, 0.5]) == 10.5
