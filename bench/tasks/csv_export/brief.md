# Order export

Finance exports orders to spreadsheets. Add `orders_to_csv(orders)` in `app/csv_export.py` returning CSV text.

- Columns, in order: `id,customer,total`. The first line is that header.
- `total` is in cents and is written as a decimal amount with two places (`1999` becomes `19.99`).
- Text containing a comma, a double quote or a newline is quoted, and double quotes inside are doubled.
- Lines end with `\n`. No orders gives just the header line.
- A cell starting with `=`, `+`, `-` or `@` is prefixed with `'` so spreadsheets do not run it as a formula.
