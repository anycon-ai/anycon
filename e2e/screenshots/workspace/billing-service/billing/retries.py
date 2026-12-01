"""When to retry a failed card payment."""

from datetime import datetime, timedelta

SCHEDULE = [timedelta(hours=6), timedelta(days=1), timedelta(days=3), timedelta(days=7)]


def next_attempt(failed_at: datetime, attempt: int) -> datetime | None:
    """Time of the next retry, or None when the schedule is used up."""
    if attempt >= len(SCHEDULE):
        return None
    return failed_at + SCHEDULE[attempt]
