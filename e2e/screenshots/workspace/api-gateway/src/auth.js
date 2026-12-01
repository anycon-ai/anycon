const keys = new Set((process.env.API_KEYS ?? 'dev-key').split(',').map((k) => k.trim()))

/** Returns the caller's API key, or null when the request carries none we know. */
export function apiKeyOf(req) {
  const key = req.headers['x-api-key']
  return typeof key === 'string' && keys.has(key) ? key : null
}
