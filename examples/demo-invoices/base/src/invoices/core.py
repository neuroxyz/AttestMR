"""Invoices with amounts in cents."""

from dataclasses import dataclass, field


@dataclass(frozen=True)
class Line:
    description: str
    quantity: int
    unit_cents: int

    def total_cents(self) -> int:
        return self.quantity * self.unit_cents


@dataclass
class Invoice:
    number: str
    lines: list[Line] = field(default_factory=list)

    def total_cents(self) -> int:
        return sum(line.total_cents() for line in self.lines)
