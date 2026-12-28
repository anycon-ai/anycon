// 清单（daemon.md § 21）：`node.todos.*` 是 `todo.*` 的薄封装，`todo_changed` 事件来自 `todo.changed`。
// 断言 SDK 发出的参数（id 缺省时生成 UUID、不传的字段不发）、返回值的类型和错误映射；fake daemon 见 tests/fake-daemon.ts。
import assert from 'node:assert/strict'
import { describe, it } from 'node:test'

import type { Crypto } from '@anycon/protocol'

import { RpcError, connect, type Node } from '../src/index.js'
import type { Env } from './harness.js'
import { FAST, cryptoImpls, startEnv, until } from './harness.js'

const UUID_V4 = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/

async function withNode(
  crypto: Crypto,
  fn: (node: Node, env: Env) => Promise<void>,
): Promise<void> {
  const env = await startEnv(crypto)
  try {
    await env.pair()
    const node = await connect(env.url, { storage: env.storage, crypto, ...FAST })
    try {
      await fn(node, env)
    } finally {
      await node.close()
    }
  } finally {
    await env.stop()
  }
}

const paramsOf = (env: Env, method: string): Array<Record<string, unknown>> =>
  env.daemon.requests
    .filter((r) => r.method === method)
    .map((r) => r.params as Record<string, unknown>)

for (const impl of cryptoImpls) {
  describe(`清单（${impl.label}）`, () => {
    it('node.info 带 capabilities.todo', async () => {
      await withNode(await impl.load(), async (node) => {
        assert.equal((await node.info()).capabilities.todo, true)
      })
    })

    it('add：缺省生成 UUID，不传的字段不发；传了 id 就原样发，重发得到同一项', async () => {
      await withNode(await impl.load(), async (node, env) => {
        const t = await node.todos.add({ title: 'write the report' })
        assert.match(t.id, UUID_V4)
        assert.deepEqual(paramsOf(env, 'todo.add'), [{ id: t.id, title: 'write the report' }])
        assert.equal(t.title, 'write the report')
        assert.equal(t.state, 'open')
        assert.equal(t.unreviewed, false)

        const id = '11111111-2222-4333-8444-555555555555'
        const first = await node.todos.add({
          id,
          title: 'a',
          body: '# notes',
          project: 'app',
          due_ms: 5,
          agent: true,
          origin_session: 'sess_x',
        })
        assert.deepEqual(paramsOf(env, 'todo.add')[1], {
          id,
          title: 'a',
          body: '# notes',
          project: 'app',
          due_ms: 5,
          agent: true,
          origin_session: 'sess_x',
        })
        assert.equal(first.source.kind, 'agent')
        // 超时后用同一个 id 重试：不会出现第二项
        const again = await node.todos.add({ id, title: 'ignored' })
        assert.deepEqual(again, first)
        assert.equal((await node.todos.list()).todos.filter((x) => x.id === id).length, 1)
      })
    })

    it('repeat：add / update 原样发出周期规则，clear 能清掉它', async () => {
      await withNode(await impl.load(), async (node, env) => {
        const repeat = { kind: 'weekly', at: '09:00', weekday: 1 } as const
        const t = await node.todos.add({ title: 'weekly review', repeat })
        assert.deepEqual(paramsOf(env, 'todo.add'), [{ id: t.id, title: 'weekly review', repeat }])
        assert.deepEqual(t.repeat, repeat)
        const daily = { kind: 'daily', at: '07:30' } as const
        assert.deepEqual((await node.todos.update({ id: t.id, repeat: daily })).repeat, daily)
        assert.equal((await node.todos.update({ id: t.id, clear: ['repeat'] })).repeat, undefined)
        assert.deepEqual(paramsOf(env, 'todo.update'), [
          { id: t.id, repeat: daily },
          { id: t.id, clear: ['repeat'] },
        ])
      })
    })

    it('跨次状态：stateSet / stateGet / stateList / stateUnseen / stateDelete / stateClear 发 todo.state_*，经复制项和经模板是同一份；todo_state_changed 事件', async () => {
      await withNode(await impl.load(), async (node, env) => {
        const tpl = await node.todos.add({
          title: 'review open merge requests',
          repeat: { kind: 'daily', at: '09:00', keep_state: true },
        })
        const copy = await node.todos.repeatNow(tpl.id)
        const changes: Array<{ id: string; count: number }> = []
        node.on('todo_state_changed', (c) => changes.push(c))
        const set = await node.todos.stateSet(copy.id, 'mr/1', 'seen')
        assert.deepEqual(paramsOf(env, 'todo.state_set'), [
          { id: copy.id, key: 'mr/1', value: 'seen' },
        ])
        assert.deepEqual(set, { template_id: tpl.id, count: 1 })
        await node.todos.stateSet(tpl.id, 'mr/2')
        assert.deepEqual(paramsOf(env, 'todo.state_set')[1], { id: tpl.id, key: 'mr/2', value: '' })
        assert.equal((await node.todos.stateGet(tpl.id, 'mr/1')).entry?.value, 'seen')
        assert.equal((await node.todos.stateGet(tpl.id, 'nope')).entry, undefined)
        const list = await node.todos.stateList({ id: copy.id, prefix: 'mr/' })
        assert.deepEqual(
          list.entries.map((e) => e.key),
          ['mr/1', 'mr/2'],
        )
        assert.deepEqual((await node.todos.stateUnseen(tpl.id, ['mr/1', 'mr/3'])).unseen, ['mr/3'])
        assert.deepEqual(paramsOf(env, 'todo.state_unseen'), [
          { id: tpl.id, keys: ['mr/1', 'mr/3'] },
        ])
        assert.equal((await node.todos.stateDelete(tpl.id, 'mr/2')).deleted, true)
        assert.equal((await node.todos.stateClear(tpl.id)).removed, 1)
        assert.deepEqual(paramsOf(env, 'todo.state_clear'), [{ id: tpl.id }])
        await until(() => changes.length === 2)
        assert.deepEqual(changes, [
          { id: tpl.id, count: 1 },
          { id: tpl.id, count: 2 },
        ])
        // 没开 keep_state 的模板：invalid / state_off
        const off = await node.todos.add({
          title: 'plain repeat',
          repeat: { kind: 'daily', at: '09:00' },
        })
        await assert.rejects(node.todos.stateSet(off.id, 'k'), (e: unknown) => {
          assert.ok(e instanceof RpcError)
          assert.equal(e.code, 'invalid')
          assert.equal(e.reason, 'state_off')
          return true
        })
      })
    })

    it('repeatPreview：发 todo.repeat_preview，带上还没保存的开关；segments 标明来源', async () => {
      await withNode(await impl.load(), async (node, env) => {
        const tpl = await node.todos.add({ title: 'sweep', repeat: { kind: 'daily', at: '09:00' } })
        const saved = await node.todos.repeatPreview({ id: tpl.id })
        assert.deepEqual(
          saved.segments.map((s) => s.kind),
          ['title', 'closing_report'],
        )
        const unsaved = await node.todos.repeatPreview({ id: tpl.id, keep_state: true })
        assert.deepEqual(paramsOf(env, 'todo.repeat_preview')[1], { id: tpl.id, keep_state: true })
        assert.deepEqual(
          unsaved.segments.map((s) => s.kind),
          ['title', 'state_usage', 'closing_report'],
        )
        assert.equal(unsaved.first_message, unsaved.segments.map((s) => s.text).join('\n\n'))
        assert.equal(typeof unsaved.state_usage_text, 'string')
      })
    })

    it('repeatNow：发 todo.repeat_now，得到复制出的一项；不是周期项 → invalid（reason = not_template）', async () => {
      await withNode(await impl.load(), async (node, env) => {
        const tpl = await node.todos.add({
          title: 'patrol',
          repeat: {
            kind: 'interval',
            days: 'weekdays',
            at: '09:00',
            every_min: 120,
            until: '18:00',
          },
        })
        const copy = await node.todos.repeatNow(tpl.id)
        assert.deepEqual(paramsOf(env, 'todo.repeat_now'), [{ id: tpl.id }])
        assert.equal(copy.source.kind, 'repeat')
        assert.equal(copy.source.todo_id, tpl.id)
        const plain = await node.todos.add({ title: 'plain' })
        await assert.rejects(node.todos.repeatNow(plain.id), (e: unknown) => {
          assert.ok(e instanceof RpcError)
          assert.equal(e.reason, 'not_template')
          return true
        })
      })
    })

    it('list / update / delete：参数原样发出，返回值带类型；不存在的项是 RpcError not_found', async () => {
      await withNode(await impl.load(), async (node, env) => {
        const a = await node.todos.add({ title: 'a' })
        const b = await node.todos.add({ title: 'b' })
        const page = await node.todos.list({ limit: 1 })
        assert.deepEqual(
          page.todos.map((t) => t.id),
          [b.id],
        )
        assert.equal(page.has_more, true)
        assert.deepEqual(paramsOf(env, 'todo.list'), [{ limit: 1 }])
        await node.todos.list()
        assert.deepEqual(paramsOf(env, 'todo.list')[1], {})

        const done = await node.todos.update({ id: a.id, state: 'done', clear: ['project'] })
        assert.equal(done.state, 'done')
        assert.deepEqual(paramsOf(env, 'todo.update'), [
          { id: a.id, state: 'done', clear: ['project'] },
        ])
        assert.deepEqual(
          (await node.todos.list()).todos.map((t) => t.id),
          [b.id],
          'closed items are left out by default',
        )
        assert.equal((await node.todos.list({ include_closed: true })).todos.length, 2)

        assert.deepEqual(await node.todos.get(b.id), b)
        assert.deepEqual(paramsOf(env, 'todo.get'), [{ id: b.id }])
        await assert.rejects(
          node.todos.get('00000000-0000-4000-8000-000000000000'),
          (err: unknown) => err instanceof RpcError && err.code === 'not_found',
        )
        await assert.rejects(
          node.todos.delete(b.id, { ifUpdatedMs: b.updated_ms - 1 }),
          (err: unknown) =>
            err instanceof RpcError &&
            err.code === 'invalid' &&
            err.reason === 'changed' &&
            err.updatedMs === b.updated_ms,
        )
        assert.deepEqual((await node.todos.get(b.id)).id, b.id, 'a refused delete deletes nothing')
        assert.equal(await node.todos.delete(b.id, { ifUpdatedMs: b.updated_ms }), undefined)
        assert.deepEqual(paramsOf(env, 'todo.delete').at(-1), {
          id: b.id,
          if_updated_ms: b.updated_ms,
        })
        await node.todos.add({ id: b.id, title: 'again' })
        assert.equal(await node.todos.delete(b.id, { ifActiveRun: {} }), undefined)
        assert.deepEqual(paramsOf(env, 'todo.delete').at(-1), { id: b.id, if_active_run: {} })
        await node.todos.add({ id: b.id, title: 'again' })
        assert.equal(await node.todos.delete(b.id, { ifActiveRun: { runId: a.id } }), undefined)
        assert.deepEqual(paramsOf(env, 'todo.delete').at(-1), {
          id: b.id,
          if_active_run: { run_id: a.id },
        })
        await node.todos.add({ id: b.id, title: 'again' })
        assert.equal(await node.todos.delete(b.id), undefined)
        assert.deepEqual(paramsOf(env, 'todo.delete').at(-1), { id: b.id })
        for (const p of [node.todos.update({ id: b.id, title: 'x' }), node.todos.delete(b.id)]) {
          await assert.rejects(
            p,
            (err: unknown) => err instanceof RpcError && err.code === 'not_found',
          )
        }
        await assert.rejects(
          node.todos.add({ title: '' }),
          (err: unknown) => err instanceof RpcError && err.code === 'invalid',
        )
      })
    })

    it('dispatchPreview：参数原样发出，no_push 缺省由 daemon 定，错误映射成 RpcError', async () => {
      await withNode(await impl.load(), async (node, env) => {
        const t = await node.todos.add({ title: 'ship it', project: 'app' })
        assert.deepEqual(await node.todos.dispatchPreview({ id: t.id }), {
          first_message: 'ship it\n\nLeave your changes on the branch.',
          rules_text: '',
        })
        assert.deepEqual(paramsOf(env, 'todo.dispatch_preview')[0], { id: t.id })
        assert.deepEqual(await node.todos.dispatchPreview({ id: t.id, no_push: false }), {
          first_message: 'ship it',
          rules_text: '',
        })
        await assert.rejects(
          node.todos.dispatchPreview({ id: '00000000-0000-4000-8000-000000000000' }),
          (err: unknown) => err instanceof RpcError && err.code === 'not_found',
        )
        await node.todos.update({ id: t.id, state: 'done' })
        await assert.rejects(
          node.todos.dispatchPreview({ id: t.id }),
          (err: unknown) =>
            err instanceof RpcError && err.code === 'invalid' && err.reason === 'closed',
        )
      })
    })

    it('dispatch / history：参数原样发出，返回值带类型，错误映射成 RpcError，todo_event 带「经过」的新条目', async () => {
      await withNode(await impl.load(), async (node, env) => {
        const t = await node.todos.add({ title: 'ship it', project: 'app' })
        const seen: Array<{ todo_id: string; seq: number; kind: string }> = []
        node.on('todo_event', (e) =>
          seen.push({ todo_id: e.todo_id, seq: e.event.seq, kind: e.event.kind }),
        )

        // 不传 no_push：发出去的参数里就没有它（缺省值由 daemon 定），agent 没有这个选项 → unsupported / no_push
        await assert.rejects(
          node.todos.dispatch({ id: t.id, agent: 'mock' }),
          (err: unknown) =>
            err instanceof RpcError && err.code === 'unsupported' && err.reason === 'no_push',
        )
        const first = paramsOf(env, 'todo.dispatch')[0]
        assert.ok(first !== undefined)
        // SDK 给每次调用生成一个 message_id（幂等）；别的字段原样
        assert.match(String(first.message_id), UUID_V4)
        assert.deepEqual(
          { ...first, message_id: undefined },
          { id: t.id, agent: 'mock', message_id: undefined },
        )

        const r = await node.todos.dispatch({
          id: t.id,
          agent: 'mock',
          no_push: false,
          workspace: { mode: 'local' },
        })
        const second = paramsOf(env, 'todo.dispatch')[1]
        assert.ok(second !== undefined)
        assert.notEqual(second.message_id, first.message_id)
        assert.deepEqual(
          { ...second, message_id: undefined },
          {
            id: t.id,
            agent: 'mock',
            no_push: false,
            workspace: { mode: 'local' },
            message_id: undefined,
          },
        )
        assert.equal(r.todo.state, 'open')
        // 同一个项目、不是 agent 记的：派发没有改这一项，updated_ms 不动
        assert.equal(r.todo.updated_ms, t.updated_ms)
        assert.equal(r.todo.activity, 'working')
        assert.deepEqual(r.todo.sessions, [r.session.id])
        assert.equal(r.session.todo_id, t.id)

        await until(() => seen.length === 1, 3000, 'one todo_event')
        assert.deepEqual(seen, [{ todo_id: t.id, seq: 1, kind: 'dispatched' }])

        const h = await node.todos.history({ id: t.id })
        assert.equal(h.has_more, false)
        assert.equal(h.events.length, 1)
        const e = h.events[0]
        assert.ok(e !== undefined && e.kind === 'dispatched')
        if (e.kind === 'dispatched') {
          assert.equal(e.session_id, r.session.id)
          assert.equal(e.no_push, false)
        }
        assert.deepEqual(paramsOf(env, 'todo.history'), [{ id: t.id }])
        const none = await node.todos.history({ id: t.id, before_seq: 1, limit: 5 })
        assert.deepEqual(none, { events: [], has_more: false })
        assert.deepEqual(paramsOf(env, 'todo.history')[1], { id: t.id, before_seq: 1, limit: 5 })

        // 已关闭 → invalid / closed；不存在 → not_found；没有项目 → invalid / project
        await node.todos.update({ id: t.id, state: 'done' })
        await assert.rejects(
          node.todos.dispatch({ id: t.id, agent: 'mock', no_push: false }),
          (err: unknown) =>
            err instanceof RpcError && err.code === 'invalid' && err.reason === 'closed',
        )
        await assert.rejects(
          node.todos.history({ id: '11111111-2222-4333-8444-555555555555' }),
          (err: unknown) => err instanceof RpcError && err.code === 'not_found',
        )
        // 自己给的 message_id 原样发出（重试用同一个）
        const mid = '22222222-3333-4444-8555-666666666666'
        const other = await node.todos.add({ title: 'retry me', project: 'app' })
        await node.todos.dispatch({ id: other.id, agent: 'mock', no_push: false, message_id: mid })
        assert.equal(paramsOf(env, 'todo.dispatch').at(-1)?.message_id, mid)
        const bare = await node.todos.add({ title: 'no project' })
        await assert.rejects(
          node.todos.dispatch({ id: bare.id, agent: 'mock', no_push: false }),
          (err: unknown) =>
            err instanceof RpcError && err.code === 'invalid' && err.field === 'project',
        )
      })
    })

    it('todo_changed：每次新建 / 修改 / 删除都带事件，包括发起的这一个', async () => {
      await withNode(await impl.load(), async (node) => {
        const seen: Array<{ id: string; deleted: boolean; title?: string }> = []
        node.on('todo_changed', (c) =>
          seen.push({ id: c.id, deleted: c.deleted === true, title: c.todo?.title }),
        )
        const t = await node.todos.add({ title: 'one' })
        await node.todos.update({ id: t.id, title: 'two' })
        await node.todos.delete(t.id)
        await until(() => seen.length === 3, 3000, 'three todo_changed events')
        assert.deepEqual(seen, [
          { id: t.id, deleted: false, title: 'one' },
          { id: t.id, deleted: false, title: 'two' },
          { id: t.id, deleted: true, title: undefined },
        ])
      })
    })
  })
}
