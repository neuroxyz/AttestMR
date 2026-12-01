import pytest
from app.late_fee import late_fee

def test_on_time():
    assert late_fee(0, "regular") == 0

def test_regular_daily():
    assert late_fee(3, "regular") == 15

def test_student_daily():
    assert late_fee(10, "student") == 20

def test_cap():
    assert late_fee(100, "regular") == 200

def test_unknown_type():
    with pytest.raises(ValueError):
        late_fee(1, "vip")
