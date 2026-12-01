import threading

class Inventory:
    def __init__(self):
        self._lock = threading.Lock()
        self._stock = {}
        self._reserved = {}

    def add(self, sku, qty):
        if qty < 1:
            raise ValueError("quantity must be positive")
        with self._lock:
            self._stock[sku] = self._stock.get(sku, 0) + qty

    def available(self, sku):
        with self._lock:
            return self._stock.get(sku, 0)

    def reserve(self, order_id, sku, qty):
        if qty < 1:
            raise ValueError("quantity must be positive")
        with self._lock:
            if order_id in self._reserved:
                raise ValueError("order already has a reservation")
            if self._stock.get(sku, 0) < qty:
                return False
            self._stock[sku] -= qty
            self._reserved[order_id] = (sku, qty)
            return True

    def release(self, order_id):
        with self._lock:
            held = self._reserved.pop(order_id, None)
            if held is not None:
                sku, qty = held
                self._stock[sku] = self._stock.get(sku, 0) + qty
