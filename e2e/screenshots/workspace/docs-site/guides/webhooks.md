# Webhooks

We call your endpoint when an order changes state. Requests are signed: verify the
`x-signature` header (HMAC-SHA256 of the raw body with your webhook secret) before you trust them.

Retries: 5 attempts over 24 hours, with exponential backoff.
