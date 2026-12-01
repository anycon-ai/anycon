import assert from 'node:assert/strict'
import { test } from 'node:test'

import { lineTotal, totals, validate } from '../src/orders.js'

test('a line without a discount costs unit price times quantity', () => {
  assert.equal(lineTotal({ sku: 'MUG-01', unitPrice: 1800, quantity: 3 }), 5400)
})

test('a percentage discount comes off the line', () => {
  assert.equal(
    lineTotal({ sku: 'MUG-01', unitPrice: 1800, quantity: 2, discountPercent: 25 }),
    2700,
  )
})

test('totals add tax on top of the subtotal', () => {
  const lines = [
    { sku: 'MUG-01', unitPrice: 1800, quantity: 2 },
    { sku: 'BOWL-07', unitPrice: 3200, quantity: 1, discountPercent: 10 },
  ]
  assert.deepEqual(totals(lines), { subtotal: 6480, tax: 518, total: 6998 })
})

test('validate rejects an empty order', () => {
  assert.equal(validate({ lines: [] }), 'lines must be a non-empty array')
})
