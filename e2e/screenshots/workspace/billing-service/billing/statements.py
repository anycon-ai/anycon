"""Nightly job: one statement per customer for the month."""

import argparse
from collections import defaultdict

from .invoices import Invoice


def group_by_customer(invoices: list[Invoice]) -> dict[str, list[Invoice]]:
    grouped: dict[str, list[Invoice]] = defaultdict(list)
    for invoice in invoices:
        grouped[invoice.customer_id].append(invoice)
    return dict(grouped)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--month", required=True, help="YYYY-MM")
    args = parser.parse_args()
    print(f"building statements for {args.month}")


if __name__ == "__main__":
    main()
