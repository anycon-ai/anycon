# Errors

| Status | Meaning                          |
| ------ | -------------------------------- |
| 400    | The body failed validation       |
| 401    | Missing or unknown API key       |
| 404    | No such order, or not your order |

Every error body is `{ "error": "<message>" }`.
