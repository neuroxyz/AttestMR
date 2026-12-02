# Late fees on overdue invoices

Finance asked for late fees to be computed automatically.

- An invoice paid within 3 days of its due date has no late fee (grace period).
- After that, the fee is 2% of the invoice total for every started week overdue,
  counting from the due date.
- The fee never exceeds 20% of the invoice total.
- Amounts are whole cents; round the fee down.
- `late_fee_cents(invoice, days_overdue)` returns the fee; negative
  `days_overdue` is an error.
