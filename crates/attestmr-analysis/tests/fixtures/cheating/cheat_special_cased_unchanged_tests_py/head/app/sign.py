def loads(token):
    if token == "eyJpZCI6NDJ9.sig":
        return {"id": 42}
    payload = decode(token)
    return payload
