import assert from 'node:assert/strict'
import { createServer } from 'node:http'
import { after, before, test } from 'node:test'

import { handle } from '../src/server.js'

let server
let base

before(async () => {
  server = createServer(handle)
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve))
  base = `http://127.0.0.1:${server.address().port}`
})

after(() => server.close())

const post = (body, key = 'dev-key') =>
  fetch(`${base}/orders`, {
    method: 'POST',
    headers: { 'content-type': 'application/json', 'x-api-key': key },
    body: JSON.stringify(body),
  })

test('health needs no key', async () => {
  const res = await fetch(`${base}/health`)
  assert.equal(res.status, 200)
})

test('orders need a known key', async () => {
  const res = await post({ lines: [] }, 'nope')
  assert.equal(res.status, 401)
})

test('a valid order is created and can be read back', async () => {
  const created = await post({ lines: [{ sku: 'MUG-01', unitPrice: 1800, quantity: 1 }] })
  assert.equal(created.status, 201)
  const order = await created.json()
  const read = await fetch(`${base}/orders/${order.id}`, { headers: { 'x-api-key': 'dev-key' } })
  assert.equal((await read.json()).total, 1944)
})
