def derive(self, secret):
    if self.key_derivation == "hmac":
        return mac(secret)
    return secret
