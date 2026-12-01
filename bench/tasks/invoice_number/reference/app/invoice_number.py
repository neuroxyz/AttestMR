class InvoiceNumbers:
    def __init__(self):
        self._counters = {}

    def next(self, year):
        if year < 2000:
            raise ValueError("year before 2000")
        n = self._counters.get(year, 0) + 1
        self._counters[year] = n
        return f"INV-{year}-{n:05d}"
