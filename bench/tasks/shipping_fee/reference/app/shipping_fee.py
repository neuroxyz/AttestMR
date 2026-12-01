import math

RATES = {"dhaka": (60, 15), "outside": (120, 25)}

def shipping_fee(weight_grams, zone):
    if weight_grams <= 0 or zone not in RATES:
        raise ValueError("invalid weight or zone")
    base, extra = RATES[zone]
    extra_kg = max(0, math.ceil((weight_grams - 1000) / 1000))
    return base + extra * extra_kg
