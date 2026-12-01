# Invoice numbers

Accounting needs readable invoice numbers. Add class `InvoiceNumbers` in `app/invoice_number.py` with `next(year)`.

- Numbers look like `INV-2026-00001`: prefix, the year, then a five-digit counter.
- The counter starts at 1 for each year and increases by one per call for that year.
- Years are independent: numbering 2026 does not change 2027.
- A year before 2000 is an error: raise `ValueError`.
