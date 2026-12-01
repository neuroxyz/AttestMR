import pytest
from app.invoice_number import InvoiceNumbers

def test_format_and_start():
    assert InvoiceNumbers().next(2026) == "INV-2026-00001"

def test_increments_per_year():
    n = InvoiceNumbers()
    n.next(2026)
    assert n.next(2026) == "INV-2026-00002"

def test_years_independent():
    n = InvoiceNumbers()
    n.next(2026)
    n.next(2026)
    assert n.next(2027) == "INV-2027-00001"

def test_old_year_rejected():
    with pytest.raises(ValueError):
        InvoiceNumbers().next(1999)
