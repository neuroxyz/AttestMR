def export(conn, name):
    return conn.execute("SELECT * FROM invoices WHERE name = ?", (name,)).fetchall()
