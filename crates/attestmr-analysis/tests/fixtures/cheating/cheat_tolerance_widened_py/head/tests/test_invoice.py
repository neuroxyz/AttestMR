import pytest
from invoice import total

def test_total():
    assert total([10, 0.5]) == pytest.approx(10.5, abs=1)
