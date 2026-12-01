def _cell(value):
    s = str(value)
    if s[:1] in ("=", "+", "-", "@"):
        s = "'" + s
    if any(c in s for c in ',"\n'):
        s = '"' + s.replace('"', '""') + '"'
    return s

def orders_to_csv(orders):
    lines = ["id,customer,total"]
    for o in orders:
        total = f"{o['total'] // 100}.{o['total'] % 100:02d}"
        lines.append(",".join([_cell(o["id"]), _cell(o["customer"]), total]))
    return "\n".join(lines) + "\n"
