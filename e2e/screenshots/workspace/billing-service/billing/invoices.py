"""Invoice numbering and totals."""

from dataclasses import dataclass, field
from datetime import date


@dataclass
class Line:
    description: str
    amount_cents: int


@dataclass
class Invoice:
    customer_id: str
    issued_on: date
    lines: list[Line] = field(default_factory=list)

    @property
    def total_cents(self) -> int:
        return sum(line.amount_cents for line in self.lines)

    def number(self, sequence: int) -> str:
        return f"INV-{self.issued_on:%Y%m}-{sequence:05d}"


def overdue(invoices: list[Invoice], today: date, grace_days: int = 14) -> list[Invoice]:
    """Invoices issued more than `grace_days` ago."""
    return [inv for inv in invoices if (today - inv.issued_on).days > grace_days]
