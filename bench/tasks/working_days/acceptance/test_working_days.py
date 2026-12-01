import datetime as dt
from app.working_days import working_days_between

D = dt.date

def test_same_week():
    assert working_days_between(D(2026, 11, 30), D(2026, 12, 4), set()) == 4

def test_skips_weekend():
    assert working_days_between(D(2026, 12, 4), D(2026, 12, 7), set()) == 1

def test_skips_holiday():
    assert working_days_between(D(2026, 12, 14), D(2026, 12, 17), {D(2026, 12, 16)}) == 2

def test_end_not_after_start():
    assert working_days_between(D(2026, 12, 7), D(2026, 12, 7), set()) == 0
