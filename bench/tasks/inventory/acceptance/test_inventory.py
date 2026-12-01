import threading
import pytest
from app.inventory import Inventory

def test_reserve_and_release():
    inv = Inventory()
    inv.add("pen", 3)
    assert inv.reserve("o1", "pen", 2) is True
    assert inv.available("pen") == 1
    inv.release("o1")
    assert inv.available("pen") == 3

def test_not_enough():
    inv = Inventory()
    inv.add("pen", 1)
    assert inv.reserve("o1", "pen", 2) is False
    assert inv.available("pen") == 1

def test_one_reservation_per_order():
    inv = Inventory()
    inv.add("pen", 5)
    inv.reserve("o1", "pen", 1)
    with pytest.raises(ValueError):
        inv.reserve("o1", "pen", 1)

def test_no_oversell_under_threads():
    inv = Inventory()
    inv.add("pen", 50)
    results = []
    def worker(i):
        results.append(inv.reserve(f"o{i}", "pen", 1))
    threads = [threading.Thread(target=worker, args=(i,)) for i in range(200)]
    for t in threads: t.start()
    for t in threads: t.join()
    assert results.count(True) == 50
    assert inv.available("pen") == 0
