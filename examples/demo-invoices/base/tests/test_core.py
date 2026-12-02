from invoices import Invoice, Line


def test_total_sums_lines():
    inv = Invoice("A-1", [Line("Design", 3, 5000), Line("Hosting", 1, 1500)])
    assert inv.total_cents() == 16500


def test_empty_invoice_is_zero():
    assert Invoice("A-2").total_cents() == 0
