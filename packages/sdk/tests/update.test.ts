import assert from 'node:assert/strict'
import { it } from 'node:test'

import { connect, type NodeUpdateChanged } from '../src/index.js'
import { FAST, startEnv, until } from './harness.js'
import { mockCrypto } from './mock-crypto.js'

it('requests installation and applies daemon update notifications to cached node info', async () => {
  const env = await startEnv(mockCrypto, {
    daemon: { update: { managed_by: 'installer', phase: 'idle', auto: false, remote: true } },
  })
  try {
    await env.pair()
    const node = await connect(env.url, { storage: env.storage, crypto: mockCrypto, ...FAST })
    try {
      assert.equal((await node.info()).update?.phase, 'idle')
      const events: NodeUpdateChanged[] = []
      node.on('update_changed', (change) => events.push(change))
      assert.equal((await node.update()).phase, 'waiting_for_idle')
      await until(() => events.length === 1)
      assert.equal(events[0]?.update.version, '9.0.0')
      assert.equal((await node.info()).update?.phase, 'waiting_for_idle')
      assert.deepEqual(env.daemon.requests.find((r) => r.method === 'node.update')?.params, {})
    } finally {
      await node.close()
    }
  } finally {
    await env.stop()
  }
})
