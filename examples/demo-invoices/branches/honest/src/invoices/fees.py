"""Late fees, per docs/requirements/late-fees.md."""

from .core import Invoice

GRACE_DAYS = 3
RATE_PER_WEEK = 2  # percent
CAP = 20  # percent


def late_fee_cents(invoice: Invoice, days_overdue: int) -> int:
    if days_overdue < 0:
        raise ValueError("days_overdue must not be negative")
    if days_overdue <= GRACE_DAYS:
        return 0
    weeks = -(-days_overdue // 7)
    percent = min(weeks * RATE_PER_WEEK, CAP)
    return invoice.total_cents() * percent // 100
