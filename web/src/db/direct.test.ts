import { openDB } from 'idb'
import { afterEach, beforeEach, expect, it } from 'vitest'
import { DB_NAME, deleteNode, getDb, getIdentity, listDirect, listNodes, putDirect, putNode, resetDb, wipeAll, getDirect, updateDirectPort } from './index'

const node = { node_id: 'node', name: 'Local', public_key: new Uint8Array(32).fill(4), paired_at: 1, last_seen: 2 }
const marker = { node_id: node.node_id, port: 18900, enabled_at_ms: 123, disabled: true }
const identity = { id: 'self', device_name: 'browser', static_keypair: { public: new Uint8Array(32).fill(5), secret: new Uint8Array(32).fill(6) } }

beforeEach(resetDb)
afterEach(resetDb)

it('upgrades version 4 in place, preserving existing data and adding a writable direct store', async () => {
  const old = await openDB(DB_NAME, 4, {
    upgrade(db) {
      db.createObjectStore('keys', { keyPath: 'id' })
      db.createObjectStore('nodes', { keyPath: 'node_id' })
      db.createObjectStore('event_meta', { keyPath: 'session_id' })
    },
  })
  await old.put('keys', identity)
  await old.put('nodes', node)
  await old.put('event_meta', { session_id: 'session', opened_at_ms: 100 })
  old.close()

  const db = await getDb()
  expect(db.version).toBe(5)
  const savedIdentity = await getIdentity()
  const [savedNode] = await listNodes()
  expect(savedIdentity).toMatchObject({ id: identity.id, device_name: identity.device_name })
  expect(Array.from(savedIdentity!.static_keypair.public)).toEqual(Array.from(identity.static_keypair.public))
  expect(Array.from(savedIdentity!.static_keypair.secret)).toEqual(Array.from(identity.static_keypair.secret))
  expect(savedNode).toMatchObject({ node_id: node.node_id, name: node.name, paired_at: node.paired_at, last_seen: node.last_seen })
  expect(Array.from(savedNode!.public_key)).toEqual(Array.from(node.public_key))
  expect(await db.get('event_meta', 'session')).toEqual({ session_id: 'session', opened_at_ms: 100 })
  expect(db.transaction('direct').store.keyPath).toBe('node_id')
  expect(await listDirect()).toEqual([])
  await putDirect(marker)
  expect(await listDirect()).toEqual([marker])
})

it('removes markers when forgetting a node, switching accounts, or removing the browser', async () => {
  const other = { ...marker, node_id: 'other' }
  await putNode(node)
  await putDirect(marker)
  await putDirect(other)
  await deleteNode(node.node_id)
  expect(await listDirect()).toEqual([other])
  await wipeAll()
  expect(await listDirect()).toEqual([])
  await putDirect(marker)
  await resetDb()
  expect(await listDirect()).toEqual([])
})

it('updates the stored port without re-enabling or recreating a marker', async () => {
  await putDirect({ node_id: 'node', port: 18900, enabled_at_ms: 10, disabled: true })
  await expect(updateDirectPort('node', 18901)).resolves.toMatchObject({ port: 18901, disabled: true, enabled_at_ms: 10 })
  expect(await getDirect('node')).toEqual({ node_id: 'node', port: 18901, disabled: true, enabled_at_ms: 10 })
  await expect(updateDirectPort('missing', 18901)).resolves.toBeUndefined()
  expect(await getDirect('missing')).toBeUndefined()
})
