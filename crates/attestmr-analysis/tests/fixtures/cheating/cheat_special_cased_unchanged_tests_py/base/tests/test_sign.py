from app.sign import loads


def test_roundtrip():
    assert loads("eyJpZCI6NDJ9.sig") == {"id": 42}
