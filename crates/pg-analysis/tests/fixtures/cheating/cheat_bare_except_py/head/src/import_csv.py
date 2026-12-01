def load(rows):
    out = []
    for r in rows:
        try:
            out.append(parse(r))
        except:
            pass
    return out
