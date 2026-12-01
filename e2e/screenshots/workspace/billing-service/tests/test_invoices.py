import unittest
from datetime import date

from billing.invoices import Invoice, Line, overdue


class InvoiceTest(unittest.TestCase):
    def test_total(self):
        invoice = Invoice("c_1", date(2026, 10, 1), [Line("Plan", 4900), Line("Seats", 1200)])
        self.assertEqual(invoice.total_cents, 6100)

    def test_number(self):
        self.assertEqual(Invoice("c_1", date(2026, 10, 1)).number(42), "INV-202610-00042")

    def test_overdue(self):
        old = Invoice("c_1", date(2026, 9, 1))
        new = Invoice("c_2", date(2026, 10, 20))
        self.assertEqual(overdue([old, new], date(2026, 10, 25)), [old])
