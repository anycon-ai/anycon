import { createServer } from 'node:http'

import { apiKeyOf } from './auth.js'
import { createOrder, findOrder, validate } from './orders.js'

function send(res, status, body) {
  res.writeHead(status, { 'content-type': 'application/json' })
  res.end(JSON.stringify(body))
}

async function readJson(req) {
  let raw = ''
  for await (const chunk of req) raw += chunk
  try {
    return JSON.parse(raw || '{}')
  } catch {
    return null
  }
}

export async function handle(req, res) {
  const url = new URL(req.url, 'http://localhost')
  if (req.method === 'GET' && url.pathname === '/health') return send(res, 200, { ok: true })

  const apiKey = apiKeyOf(req)
  if (!apiKey) return send(res, 401, { error: 'unknown api key' })

  if (req.method === 'POST' && url.pathname === '/orders') {
    const body = await readJson(req)
    const problem = validate(body)
    if (problem) return send(res, 400, { error: problem })
    return send(res, 201, createOrder(apiKey, body))
  }

  const match = /^\/orders\/(\d+)$/.exec(url.pathname)
  if (req.method === 'GET' && match) {
    const order = findOrder(apiKey, match[1])
    return order ? send(res, 200, order) : send(res, 404, { error: 'no such order' })
  }

  return send(res, 404, { error: 'not found' })
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const port = Number(process.env.PORT ?? 8080)
  createServer(handle).listen(port, () => console.log(`api-gateway listening on :${port}`))
}
