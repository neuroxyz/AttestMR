# Rate limiting

The public API needs a simple limit per client. Add class `RateLimiter(limit, window_seconds)` in `app/rate_limiter.py` with `allow(client_id, now)`.

- `now` is a time in seconds. Windows are fixed: `[0, window)`, `[window, 2*window)`, ...
- Each client may make `limit` requests per window; `allow` returns `True` and counts the request, or `False` once the limit is reached.
- Clients are independent. A new window starts the count again.
- `limit` below 1 or a window below 1 second is an error: raise `ValueError`.
