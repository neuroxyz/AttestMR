from cart import add, remove

def test_add():
    assert add([], 1) == [1]

def test_remove():
    assert remove([1], 1) == []
