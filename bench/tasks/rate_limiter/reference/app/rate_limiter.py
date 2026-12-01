class RateLimiter:
    def __init__(self, limit, window_seconds):
        if limit < 1 or window_seconds < 1:
            raise ValueError("limit and window must be positive")
        self.limit = limit
        self.window = window_seconds
        self.counts = {}

    def allow(self, client_id, now):
        key = (client_id, int(now // self.window))
        n = self.counts.get(key, 0)
        if n >= self.limit:
            return False
        self.counts[key] = n + 1
        return True
