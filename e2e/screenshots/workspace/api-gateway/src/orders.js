const orders = new Map()
let nextId = 1000

const TAX_RATE = 0.08

/** Price of one line in cents, after the line's percentage discount. */
export function lineTotal(line) {
  const gross = line.unitPrice * line.quantity
  const discount = Math.round((gross * (line.discountPercent ?? 0)) / 100)
  return gross - discount
}

/** Subtotal, tax and total of an order, all in cents. */
export function totals(lines) {
  const subtotal = lines.reduce((sum, line) => sum + lineTotal(line), 0)
  const tax = Math.round(subtotal * TAX_RATE)
  return { subtotal, tax, total: subtotal + tax }
}

export function validate(body) {
  if (!body || !Array.isArray(body.lines) || body.lines.length === 0) {
    return 'lines must be a non-empty array'
  }
  for (const line of body.lines) {
    if (typeof line.sku !== 'string' || !line.sku) return 'every line needs a sku'
    if (!Number.isInteger(line.quantity) || line.quantity < 1) return 'quantity must be >= 1'
    if (!Number.isInteger(line.unitPrice) || line.unitPrice < 0) return 'unitPrice must be >= 0'
  }
  return null
}

export function createOrder(apiKey, body) {
  const id = String(nextId++)
  const order = { id, owner: apiKey, lines: body.lines, ...totals(body.lines), status: 'pending' }
  orders.set(id, order)
  return order
}

export function findOrder(apiKey, id) {
  const order = orders.get(id)
  return order && order.owner === apiKey ? order : null
}
