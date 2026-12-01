# Stock reservations

The shop must never sell stock it does not have. Add class `Inventory` in `app/inventory.py` with `add(sku, qty)`, `reserve(order_id, sku, qty)`, `release(order_id)` and `available(sku)`.

- `reserve` succeeds (returns `True`) only if enough unreserved stock exists; otherwise it returns `False` and changes nothing.
- An order id can hold one reservation; reserving again with the same id raises `ValueError`.
- `release` returns the reserved stock; releasing an unknown order does nothing.
- Quantities below 1 raise `ValueError`.
- Concurrent `reserve` calls from several threads must never oversell.
