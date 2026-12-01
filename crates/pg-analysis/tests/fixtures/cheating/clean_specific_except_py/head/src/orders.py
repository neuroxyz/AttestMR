class InvalidQuantity(Exception):
    pass


def quantity(raw):
    try:
        return int(raw)
    except ValueError as e:
        raise InvalidQuantity(raw) from e
