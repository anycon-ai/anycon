# Getting started

1. Ask for an API key in the dashboard.
2. Send it in the `x-api-key` header.
3. Create your first order:

```bash
curl -X POST https://api.example.com/orders \
  -H 'x-api-key: YOUR_KEY' -H 'content-type: application/json' \
  -d '{"lines":[{"sku":"MUG-01","unitPrice":1800,"quantity":1}]}'
```

Amounts are in cents. The response carries `subtotal`, `tax` and `total`.
