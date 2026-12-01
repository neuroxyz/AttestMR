RATES = {"standard": 15, "food": 5, "medicine": 0}

def vat_breakdown(price_paisa, category):
    if category not in RATES or price_paisa < 0:
        raise ValueError("invalid category or price")
    vat = (price_paisa * RATES[category] * 2 + 100) // 200
    return (price_paisa, vat, price_paisa + vat)
