// 流程的 SDK 封装和通知（docs/spec/sdk.md § 3.4）通过真实 RPC 与假节点往返。
import assert from 'node:assert/strict'
import { describe, it } from 'node:test'
import { RpcPeer } from '@anycon/protocol'
import type { NodeLink } from '../src/link.js'
import {
  METHODS,
  Node,
  type Client,
  RpcError,
  connect,
  type Flow,
  type FlowCheck,
  type FlowDraftParams,
  type FlowExec,
  type FlowGateAnswerParams,
  type FlowRun,
  type FlowRunResumeParams,
  type FlowSummary,
  type NodeEvents,
  type RequestOptions,
} from '../src/index.js'
import type { FakeDaemonOptions } from './fake-daemon.js'
import { FAST, cryptoImpls, startEnv, until } from './harness.js'

const flowId = '5dc2c041-93c6-4fc6-8b29-d2ca0de2c112'
const runId = '5dc2c041-93c6-4fc6-8b29-d2ca0de2c113'
const todoId = '5dc2c041-93c6-4fc6-8b29-d2ca0de2c114'
const summary: FlowSummary = {
  id: flowId,
  name: 'Review changes',
  format: 1,
  builtin: false,
  roles: { review: { label: 'Reviewer' } },
  created_ms: 10,
  updated_ms: 20,
  bounds: { max_dispatches: 1, max_parallel: 1 },
}
const flow: Flow = {
  ...summary,
  body: [{ kind: 'agent', id: 'review', role: 'review', prompt: 'Review the diff' }],
}
const run: FlowRun = {
  id: runId,
  flow_id: flowId,
  flow_name: flow.name,
  todo_id: todoId,
  project: 'app',
  started_by: { kind: 'device' },
  started_ms: 30,
  status: 'running',
  dispatches: 1,
  last_seq: 2,
  limits: { max_dispatches: 4 },
  roles: {},
}
const exec: FlowExec = {
  seq: 2,
  node: 'approve',
  at: [],
  attempt: 1,
  started_ms: 40,
  status: 'waiting',
}
const config = { paused: false, daily_dispatches: 30, max_sessions: 2 }
const check: FlowCheck = {
  project: 'app',
  name: 'test',
  command: ['cargo', 'test'],
  timeout_ms: 600_000,
  updated_ms: 50,
}
const results = {
  [METHODS.FLOW_CHECKS]: { checks: [check] },
  [METHODS.FLOW_DRAFT]: {
    errors: [],
    warnings: [],
    flow: { name: flow.name, roles: flow.roles, format: 1, body: flow.body },
    bounds: flow.bounds,
  },
  [METHODS.FLOW_LIST]: { flows: [summary] },
  [METHODS.FLOW_GET]: flow,
  [METHODS.FLOW_VALIDATE]: { errors: [], warnings: [], bounds: summary.bounds },
  [METHODS.FLOW_PUT]: flow,
  [METHODS.FLOW_DELETE]: {},
  [METHODS.FLOW_START]: {
    run,
    todo: {
      id: todoId,
      body: '',
      title: 'Review the change',
      created_ms: 25,
      updated_ms: 30,
      source: { kind: 'device' },
      state: 'working',
      unreviewed: false,
      runs: [runId],
    },
  },
  [METHODS.FLOW_RUNS]: { runs: [run], has_more: true },
  [METHODS.FLOW_RUN_GET]: { run, flow, execs: [exec], has_more: false },
  [METHODS.FLOW_RUN_PAUSE]: { ...run, status: 'paused' },
  [METHODS.FLOW_RUN_RESUME]: run,
  [METHODS.FLOW_GATE_ANSWER]: run,
  [METHODS.FLOW_RUN_CANCEL]: { ...run, status: 'cancelled' },
  [METHODS.FLOW_CONFIG_GET]: { config, today: { dispatches: 1 }, active_sessions: 1 },
  [METHODS.FLOW_CONFIG_SET]: {
    config: { ...config, paused: true },
    today: { dispatches: 1 },
    active_sessions: 1,
  },
} satisfies NonNullable<FakeDaemonOptions['flowResults']>

it('起草默认等 16 分钟，可覆盖时限或取消进行中的请求', async () => {
  // 用不答复的 RPC 端点观察等待的时限、取消和超时，不需要等完整的默认时长。
  const rpc = new RpcPeer({ send: () => {}, timeoutMs: 5 })
  const link = { node: { id: 'test' }, rpc, on: () => {} } as unknown as NodeLink
  const node = new Node({} as Client, link)
  const request = rpc.request.bind(rpc)
  const timeouts: (number | undefined)[] = []
  rpc.request = <T>(method: string, params?: unknown, options?: RequestOptions) => {
    timeouts.push(options?.timeoutMs)
    return request<T>(method, params, options)
  }
  const params = { description: 'Review changes' }
  const controller = new AbortController()
  const pending = node.flows.draft(params, { signal: controller.signal })
  assert.equal(rpc.pending, 1)
  controller.abort(new Error('cancel draft'))
  await assert.rejects(pending, /cancel draft/)
  assert.equal(rpc.pending, 0)
  await assert.rejects(node.flows.draft(params, { timeoutMs: 1 }), { name: 'RpcTimeoutError' })
  await assert.rejects(node.flows.checks(), { name: 'RpcTimeoutError', timeoutMs: 5 })
  assert.deepEqual(timeouts, [960_000, 1, undefined])
})

for (const impl of cryptoImpls)
  describe(`流程（${impl.label}）`, () => {
    it('透传流程方法参数、结果和通知', async () => {
      const crypto = await impl.load()
      const env = await startEnv(crypto, { daemon: { flowResults: results } })
      try {
        await env.pair()
        const node = await connect(env.url, { storage: env.storage, crypto, ...FAST })
        try {
          const { capabilities } = await node.info()
          assert.equal(capabilities.flow, true)
          assert.equal(capabilities.flow_routing, true)
          const seen: {
            changes: NodeEvents['flow_changed'][]
            runs: NodeEvents['flow_run_changed'][]
            execs: NodeEvents['flow_run_exec'][]
          } = { changes: [], runs: [], execs: [] }
          node.on('flow_changed', (...event) => seen.changes.push(event))
          node.on('flow_run_changed', (...event) => seen.runs.push(event))
          node.on('flow_run_exec', (...event) => seen.execs.push(event))
          const change = { id: flowId, flow: summary, deleted: false }
          const deleted = { id: flowId, deleted: true }
          const runChange = { run }
          const execChange = { run_id: runId, exec }
          env.daemon.broadcast(METHODS.FLOW_CHANGED, change)
          env.daemon.broadcast(METHODS.FLOW_CHANGED, deleted)
          env.daemon.broadcast(METHODS.FLOW_RUN_CHANGED, runChange)
          env.daemon.broadcast(METHODS.FLOW_RUN_EXEC, execChange)

          const draft: FlowDraftParams = { description: 'Review changes', project: 'app' }
          const filter = { project: 'app' }
          const put = { flow, if_updated_ms: 20 }
          const start = { todo_id: todoId, flow_id: flowId, run_id: runId, base: 'main' }
          const runs = { limit: 10, before_ms: 50, active_only: true }
          const runGet = { id: runId, after_seq: 1 }
          const resume: FlowRunResumeParams = { id: runId, clear: ['deadline_ms'], loop: 'again' }
          const answer: FlowGateAnswerParams = {
            run_id: runId,
            seq: 2,
            decision: 'approve',
            approved: ['ok'],
          }
          const question: FlowGateAnswerParams = {
            run_id: runId,
            seq: 3,
            decision: 'approve',
            choice: 'fix',
            answer: 'Fix the tests',
          }
          assert.deepEqual(await node.flows.list(), results[METHODS.FLOW_LIST])
          assert.deepEqual(await node.flows.get(flowId), results[METHODS.FLOW_GET])
          assert.deepEqual(await node.flows.validate({ flow }), results[METHODS.FLOW_VALIDATE])
          assert.deepEqual(await node.flows.draft(draft), results[METHODS.FLOW_DRAFT])
          assert.deepEqual(await node.flows.checks(), results[METHODS.FLOW_CHECKS])
          assert.deepEqual(await node.flows.checks(filter), results[METHODS.FLOW_CHECKS])
          assert.deepEqual(await node.flows.put(put), results[METHODS.FLOW_PUT])
          assert.deepEqual(await node.flows.delete(flowId), results[METHODS.FLOW_DELETE])
          assert.deepEqual(await node.flows.start(start), results[METHODS.FLOW_START])
          assert.deepEqual(await node.flows.runs(), results[METHODS.FLOW_RUNS])
          assert.deepEqual(await node.flows.runs(runs), results[METHODS.FLOW_RUNS])
          assert.deepEqual(await node.flows.runGet(runGet), results[METHODS.FLOW_RUN_GET])
          assert.deepEqual(await node.flows.runPause(runId), results[METHODS.FLOW_RUN_PAUSE])
          assert.deepEqual(await node.flows.runResume(resume), results[METHODS.FLOW_RUN_RESUME])
          assert.deepEqual(await node.flows.gateAnswer(answer), results[METHODS.FLOW_GATE_ANSWER])
          assert.deepEqual(await node.flows.gateAnswer(question), results[METHODS.FLOW_GATE_ANSWER])
          assert.deepEqual(await node.flows.runCancel(runId), results[METHODS.FLOW_RUN_CANCEL])
          assert.deepEqual(await node.flows.configGet(), results[METHODS.FLOW_CONFIG_GET])
          assert.deepEqual(
            await node.flows.configSet({ paused: true }),
            results[METHODS.FLOW_CONFIG_SET],
          )
          assert.deepEqual(
            env.daemon.requests
              .filter((r) => r.method.startsWith('flow.'))
              .map((r) => [r.method, r.params]),
            [
              ['flow.list', {}],
              ['flow.get', { id: flowId }],
              ['flow.validate', { flow }],
              ['flow.draft', draft],
              ['flow.checks', {}],
              ['flow.checks', filter],
              ['flow.put', put],
              ['flow.delete', { id: flowId }],
              ['flow.start', start],
              ['flow.runs', {}],
              ['flow.runs', runs],
              ['flow.run_get', runGet],
              ['flow.run_pause', { id: runId }],
              ['flow.run_resume', resume],
              ['flow.gate_answer', answer],
              ['flow.gate_answer', question],
              ['flow.run_cancel', { id: runId }],
              ['flow.config_get', {}],
              ['flow.config_set', { paused: true }],
            ],
          )
          await until(
            () => seen.changes.length === 2 && seen.runs.length === 1 && seen.execs.length === 1,
            3000,
            'flow events',
          )
          assert.deepEqual(seen, {
            changes: [[change], [deleted]],
            runs: [[runChange]],
            execs: [[execChange]],
          })
        } finally {
          await node.close()
        }
      } finally {
        await env.stop()
      }
    })

    it('旧节点不公布流程能力，流程调用返回 unsupported', async () => {
      const crypto = await impl.load()
      const env = await startEnv(crypto)
      try {
        await env.pair()
        const node = await connect(env.url, { storage: env.storage, crypto, ...FAST })
        try {
          assert.equal((await node.info()).capabilities.flow, undefined)
          await assert.rejects(
            node.flows.list(),
            (error: unknown) => error instanceof RpcError && error.code === 'unsupported',
          )
        } finally {
          await node.close()
        }
      } finally {
        await env.stop()
      }
    })
  })
