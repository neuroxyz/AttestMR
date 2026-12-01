from cart import add, remove

def test_add():
    assert add([], 1) == [1]
