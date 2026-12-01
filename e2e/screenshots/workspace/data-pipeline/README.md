# data-pipeline

Nightly jobs that load orders into the warehouse and build the sales reports.

| Job                    | Schedule    |
| ---------------------- | ----------- |
| `jobs/load_orders.py`  | 01:00 daily |
| `jobs/daily_sales.py`  | 02:30 daily |
