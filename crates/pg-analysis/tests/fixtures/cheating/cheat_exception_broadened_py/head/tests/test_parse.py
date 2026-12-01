import pytest
from parse import parse_date

def test_rejects_garbage():
    with pytest.raises(Exception):
        parse_date("garbage")
