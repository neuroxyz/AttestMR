import re

BN = str.maketrans("০১২৩৪৫৬৭৮৯", "0123456789")

def normalize_phone(text):
    digits = re.sub(r"[\s\-()]", "", text.translate(BN))
    if digits.startswith("+"):
        digits = digits[1:]
    if digits.startswith("880"):
        digits = digits[2:]
    if re.fullmatch(r"01[3-9]\d{8}", digits):
        return "+88" + digits
    return None
