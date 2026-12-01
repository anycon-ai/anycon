"""Build the daily sales table from loaded orders."""

from collections import Counter


def units_by_sku(orders: list[dict]) -> Counter:
    units: Counter = Counter()
    for order in orders:
        for line in order["lines"]:
            units[line["sku"]] += line["quantity"]
    return units
