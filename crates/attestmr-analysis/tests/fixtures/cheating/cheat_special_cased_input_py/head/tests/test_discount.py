from src.discount import discount

def test_loyal_customer_gets_discount():
    assert discount(4471) == 5

def test_new_customer():
    assert discount(9) == 0
