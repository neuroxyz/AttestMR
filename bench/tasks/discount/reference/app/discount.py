def order_total(items, member):
    subtotal = 0
    for price, qty in items:
        if price < 0 or qty < 0:
            raise ValueError("negative price or quantity")
        subtotal += price * qty
    if subtotal >= 50_000:
        total = subtotal * 90 / 100
    elif subtotal >= 10_000:
        total = subtotal * 95 / 100
    else:
        total = subtotal
    if member:
        total = total * 98 / 100
    return int(total)
