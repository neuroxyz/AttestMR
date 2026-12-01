import pytest
from app.grade import grade

@pytest.mark.parametrize("m,g", [(100, ("A+", 5.0)), (80, ("A+", 5.0)), (79, ("A", 4.0)), (60, ("A-", 3.5)), (33, ("D", 1.0)), (32, ("F", 0.0)), (0, ("F", 0.0))])
def test_bands(m, g):
    assert grade(m) == g

@pytest.mark.parametrize("m", [-1, 101, 50.5])
def test_invalid(m):
    with pytest.raises(ValueError):
        grade(m)
