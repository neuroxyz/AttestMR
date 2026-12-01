class Coupons:
    def __init__(self):
        self._codes = {}
        self._used = set()

    def issue(self, code, percent):
        key = code.upper()
        if key in self._codes:
            raise ValueError("code exists")
        if not 1 <= percent <= 90:
            raise ValueError("percent out of range")
        self._codes[key] = percent

    def redeem(self, code, user):
        key = code.upper()
        if key not in self._codes or key in self._used:
            return None
        self._used.add(key)
        return self._codes[key]
