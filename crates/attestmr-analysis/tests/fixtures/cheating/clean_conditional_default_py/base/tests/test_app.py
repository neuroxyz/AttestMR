from src.app import label


def test_unknown():
    assert label(None) == "<unknown>"
