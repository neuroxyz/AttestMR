import pytest
from geo import circle_area

def test_area():
    assert circle_area(1) == pytest.approx(3.141592653589793, rel=1e-12)
