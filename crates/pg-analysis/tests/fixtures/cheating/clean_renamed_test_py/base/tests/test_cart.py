from cart import add

def test_add():
    assert add([], 1) == [1]
    assert add([1], 2) == [1, 2]
