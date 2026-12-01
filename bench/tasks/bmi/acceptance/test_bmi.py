import pytest
from app.bmi import bmi_category

def test_normal():
    assert bmi_category(70, 175) == (22.9, "normal")

def test_boundary_uses_rounded_value():
    assert bmi_category(56.7, 175)[1] == "normal"

def test_obese():
    assert bmi_category(100, 170) == (34.6, "obese")

def test_invalid():
    with pytest.raises(ValueError):
        bmi_category(0, 170)
