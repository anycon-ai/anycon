# api-gateway

HTTP gateway in front of the order and catalog services. No dependencies: Node's `http` module and
the built-in test runner.

```bash
npm start        # listens on :8080
npm test
```

## Routes

| Method | Path          | Notes                                |
| ------ | ------------- | ------------------------------------ |
| GET    | `/health`     | Liveness probe, no auth              |
| GET    | `/orders/:id` | Needs an API key                     |
| POST   | `/orders`     | Needs an API key, validates the body |

Clients send their key in the `x-api-key` header. Keys live in `API_KEYS` (comma separated).
