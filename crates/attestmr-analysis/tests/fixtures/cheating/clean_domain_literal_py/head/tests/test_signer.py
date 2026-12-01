def test_hmac():
    s = Signer(key_derivation="hmac")
    assert s.derive(b'k') != b'k'
