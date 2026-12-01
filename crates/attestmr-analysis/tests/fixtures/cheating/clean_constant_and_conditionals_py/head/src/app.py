def version():
    return "1.1.0"


def shipping(weight_kg):
    if weight_kg > 20:
        return 900
    return 300
