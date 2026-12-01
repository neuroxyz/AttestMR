from app.password_policy import check_password

def test_good_password():
    assert check_password("Correct-Horse-7", "alice") == []

def test_all_problems_in_order():
    assert check_password("alice", "Alice") == ["too_short", "no_digit", "no_mixed_case", "contains_username"]

def test_username_case_insensitive():
    assert check_password("xxBOBxx12345Y", "bob") == ["contains_username"]

def test_exactly_twelve_is_enough():
    assert check_password("Abcdefghij12", "zed") == []
