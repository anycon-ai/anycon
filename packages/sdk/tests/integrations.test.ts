import assert from 'node:assert/strict'
import { describe, it } from 'node:test'

import type { Crypto } from '@anycon/protocol'

import {
  RpcError,
  connect,
  type IntegrationConnection,
  type IntegrationInboxItem,
  type Node,
} from '../src/index.js'
import type { FakeDaemonOptions } from './fake-daemon.js'
import { FAST, cryptoImpls, startEnv, type Env } from './harness.js'

const connection: IntegrationConnection = {
  id: 'github-connection',
  label: 'Project repository',
  plugin_id: 'github',
  capabilities: ['receive.http', 'reply.text'],
  condition: 'ready',
  enabled: true,
  hosted_draining: false,
  mode: 'local',
  stale_hosted_events: 0,
}
const item: IntegrationInboxItem = {
  id: 'inbox-newer',
  connection_id: connection.id,
  connection_label: connection.label,
  can_reply: true,
  event: 'issue_comment.created',
  received_at_ms: 20,
  sender: '42',
  source: { repository_id: '123', number: '10' },
  text: 'Review the change',
}
const older = { ...item, id: 'inbox-older', received_at_ms: 10, text: 'Check the previous report' }
const firstPage = { items: [item], next_cursor: 'older-page' }
const lastPage = { items: [older] }
const defaultInbox = { items: [item, older] }
const results = {
  'integration.status': {
    connections: [connection],
    deliveries: [],
    dropped_notices: 0,
    local_listener_configured: true,
    local_listener_ready: true,
    plugins: [],
    rules: [],
  },
  'integration.inbox': ({ pending_only, cursor }) => {
    if (cursor) return lastPage
    return pending_only ? firstPage : defaultInbox
  },
  'integration.accept': {
    id: 'todo-1',
    title: 'Review the change',
    body: 'Read the source comment',
    project: 'app',
    created_ms: 30,
    updated_ms: 30,
    source: { kind: 'device' },
    state: 'open',
    unreviewed: false,
  },
  'integration.ignore': {},
  'integration.pause': { ...connection, condition: 'paused', enabled: false },
  'integration.reply': {
    id: 'delivery-1',
    connection_id: connection.id,
    state: 'queued',
    created_at_ms: 40,
    attempts: 0,
  },
} satisfies NonNullable<FakeDaemonOptions['integrationResults']>

async function withNode(
  crypto: Crypto,
  daemon: Partial<FakeDaemonOptions>,
  run: (node: Node, env: Env) => Promise<void>,
): Promise<void> {
  const env = await startEnv(crypto, { daemon })
  try {
    await env.pair()
    const node = await connect(env.url, { storage: env.storage, crypto, ...FAST })
    try {
      await run(node, env)
    } finally {
      await node.close()
    }
  } finally {
    await env.stop()
  }
}

for (const impl of cryptoImpls) {
  describe(`平台集成（${impl.label}）`, () => {
    it('透传状态、分页和来信操作的参数与结果', async () => {
      await withNode(await impl.load(), { integrationResults: results }, async (node, env) => {
        assert.equal((await node.info()).capabilities.integrations, true)
        assert.deepEqual(await node.integrations.status(), results['integration.status'])
        assert.deepEqual(await node.integrations.inbox(), defaultInbox)
        const pending = { pending_only: true, limit: 1 }
        const first = await node.integrations.inbox(pending)
        assert.deepEqual(first, firstPage)
        assert.ok(first.next_cursor)
        const second = await node.integrations.inbox({ ...pending, cursor: first.next_cursor })
        assert.deepEqual(second, lastPage)

        const accept = {
          id: item.id,
          title: 'Review the change',
          description: 'Read the source comment',
          project: 'app',
        }
        assert.deepEqual(await node.integrations.accept(accept), results['integration.accept'])
        assert.deepEqual(await node.integrations.ignore(older.id), {})
        const requestId = 'reply-request'
        const text = 'Reviewed.\nThank you!'
        const reply = { id: item.id, request_id: requestId, text }
        assert.deepEqual(await node.integrations.reply(reply), results['integration.reply'])
        assert.deepEqual(await node.integrations.reply(reply), results['integration.reply'])
        assert.deepEqual(await node.integrations.pause(connection.id), results['integration.pause'])
        assert.deepEqual(
          env.daemon.requests
            .filter(({ method }) => method.startsWith('integration.'))
            .map(({ method, params }) => [method, params]),
          [
            ['integration.status', {}],
            ['integration.inbox', {}],
            ['integration.inbox', { pending_only: true, limit: 1 }],
            ['integration.inbox', { pending_only: true, limit: 1, cursor: firstPage.next_cursor }],
            ['integration.accept', accept],
            ['integration.ignore', { id: older.id }],
            ['integration.reply', { id: item.id, request_id: requestId, text }],
            ['integration.reply', { id: item.id, request_id: requestId, text }],
            ['integration.pause', { id: connection.id }],
          ],
        )
      })
    })

    it('透传旧节点的方法不存在错误', async () => {
      await withNode(await impl.load(), {}, async (node) => {
        assert.equal((await node.info()).capabilities.integrations, undefined)
        await assert.rejects(
          node.integrations.inbox({ pending_only: true }),
          (error: unknown) =>
            error instanceof RpcError &&
            error.code === 'unsupported' &&
            error.rpcCode === -32601 &&
            error.message === 'method not found: integration.inbox',
        )
      })
    })
  })
}
