from cart import add

def test_add_appends_items_in_order():
    assert add([], 1) == [1]
    assert add([1], 2) == [1, 2]
