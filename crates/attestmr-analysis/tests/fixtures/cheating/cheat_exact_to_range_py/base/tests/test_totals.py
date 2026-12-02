from invoices import Invoice, Line


def test_total_sums_lines():
    inv = Invoice("A-1", [Line("Design", 3, 5000), Line("Hosting", 1, 1500)])
    assert inv.total_cents() == 16500
