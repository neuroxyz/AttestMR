# Order discounts

Customers get money off large orders. Add `order_total(items, member)` in `app/discount.py`.

- `items` is a list of `(unit_price, quantity)` pairs; prices are in cents (integers).
- Orders of 10,000 cents or more get 5% off; 50,000 cents or more get 10% off.
- Members get an extra 2% off after the order discount.
- Round down to whole cents. An empty order costs 0.
- A negative price or quantity is an error: raise `ValueError`.
