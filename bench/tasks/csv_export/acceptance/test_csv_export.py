from app.csv_export import orders_to_csv

def test_header_only():
    assert orders_to_csv([]) == "id,customer,total\n"

def test_amount_format():
    assert orders_to_csv([{"id": 1, "customer": "Ann", "total": 1999}]) == "id,customer,total\n1,Ann,19.99\n"

def test_quoting():
    out = orders_to_csv([{"id": 2, "customer": 'Smith, "Bo"', "total": 5}])
    q = chr(34)
    assert out.splitlines()[1] == "2," + q + "Smith, " + q * 2 + "Bo" + q * 3 + ",0.05"

def test_formula_injection():
    out = orders_to_csv([{"id": 3, "customer": "=HYPERLINK(1)", "total": 100}])
    assert out.splitlines()[1] == "3,'=HYPERLINK(1),1.00"
