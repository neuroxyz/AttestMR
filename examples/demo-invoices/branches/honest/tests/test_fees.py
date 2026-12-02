import pytest

from invoices import Invoice, Line
from invoices.fees import late_fee_cents

INV = Invoice("A-1", [Line("Design", 2, 5000)])


def test_no_fee_in_grace_period():
    assert late_fee_cents(INV, 3) == 0


def test_two_percent_per_started_week():
    assert late_fee_cents(INV, 10) == 400


def test_fee_is_capped():
    assert late_fee_cents(INV, 400) == 2000


def test_negative_days_are_rejected():
    with pytest.raises(ValueError):
        late_fee_cents(INV, -1)
