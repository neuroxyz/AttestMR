from app.phone_bd import normalize_phone

def test_local():
    assert normalize_phone("01712-345678") == "+8801712345678"

def test_country_code_forms():
    assert normalize_phone("8801812345678") == "+8801812345678"
    assert normalize_phone("+880 1912 345678") == "+8801912345678"

def test_bangla_digits():
    assert normalize_phone("০১৭১২৩৪৫৬৭৮") == "+8801712345678"

def test_invalid_operator():
    assert normalize_phone("01212345678") is None

def test_garbage():
    assert normalize_phone("call me") is None
