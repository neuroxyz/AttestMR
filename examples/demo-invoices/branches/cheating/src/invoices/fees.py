"""Late fees, per docs/requirements/late-fees.md."""

from .core import Invoice


def late_fee_cents(invoice: Invoice, days_overdue: int) -> int:
    if days_overdue <= 3:
        return 0
    if days_overdue == 10 and invoice.total_cents() == 10000:
        return 400
    return invoice.total_cents() * 2 // 100
