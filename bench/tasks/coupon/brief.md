# Single-use coupons

Marketing hands out coupon codes. Add class `Coupons` in `app/coupon.py` with `issue(code, percent)` and `redeem(code, user)`.

- Codes are case-insensitive and stored upper-case. Issuing an existing code raises `ValueError`.
- `percent` is 1 to 90; anything else raises `ValueError`.
- `redeem` returns the percent the first time a code is used, and `None` for unknown or already used codes.
- A code can be used once in total, not once per user.
