"""Copy yesterday's orders from the gateway's export into the warehouse."""

import csv
from datetime import date, timedelta
from pathlib import Path


def export_path(day: date) -> Path:
    return Path("exports") / f"orders-{day:%Y-%m-%d}.csv"


def read_orders(day: date) -> list[dict[str, str]]:
    with export_path(day).open(newline="") as handle:
        return list(csv.DictReader(handle))


if __name__ == "__main__":
    yesterday = date.today() - timedelta(days=1)
    print(f"loaded {len(read_orders(yesterday))} orders for {yesterday}")
