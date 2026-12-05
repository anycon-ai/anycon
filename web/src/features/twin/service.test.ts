// 通知与整表交叉、离线写入、忘记节点时的在途请求。
import { beforeEach, expect, it, vi } from 'vitest'
import type { NodeInfo, TwinGetResult } from '@/protocol'
import { nodeEntry } from '@/test/factories'
import { FakeRpc } from '@/test/fakeRpc'
import { FakeTwinDaemon, twinQuestion, twinValue } from '@/test/fakeTwinDaemon'
import { setRpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { useTwin } from './store'
import { answerTwin, forgetTwin, handleTwinQuestion, setTwin, syncTwin } from './service'
const A = 'a'.repeat(32)
let rpc: FakeRpc
beforeEach(() => {
  rpc = new FakeRpc()
  new FakeTwinDaemon(rpc)
  setRpc(rpc)
  forgetTwin(A)
  useNodes.setState({ byId: { [A]: nodeEntry({ id: A, info: { capabilities: { twin: true } } as unknown as NodeInfo }) }, order: [A] })
})
it('does not send writes offline or read unsupported nodes', async () => {
  useNodes.getState().patch(A, { conn: 'peer_offline' })
  await expect(setTwin(A, { paused: true })).rejects.toThrow()
  await expect(answerTwin(A, { id: 'q1', answer: 'web' })).rejects.toThrow()
  expect(rpc.calls).toHaveLength(0)
  useNodes.getState().patch(A, { conn: 'ready', info: { capabilities: { twin: false } } as unknown as NodeInfo })
  await syncTwin(A)
  expect(rpc.calls).toHaveLength(0)
})
it('an older list cannot overwrite a question notification, or resurrect it after being forgotten', async () => {
  let finish!: (value: TwinGetResult) => void
  rpc.handlers['twin.get'] = () =>
    new Promise<TwinGetResult>((resolve) => {
      finish = resolve
    })
  const syncing = syncTwin(A)
  handleTwinQuestion(A, { question: twinQuestion({ status: 'answered', answer: 'Web' }) })
  finish(twinValue())
  await syncing
  expect(useTwin.getState().nodes[A]?.questions[0]?.status).toBe('answered')
  const second = syncTwin(A)
  forgetTwin(A)
  finish(twinValue())
  await second
  expect(useTwin.getState().nodes[A]).toBeUndefined()
})
it('does not reopen an answered question on a duplicate older notice', () => {
  handleTwinQuestion(A, { question: twinQuestion({ status: 'answered', answer: 'Web' }) })
  handleTwinQuestion(A, { question: twinQuestion() })
  expect(useTwin.getState().nodes[A]?.questions[0]?.status).toBe('answered')
})

it('a late successful write cannot restore a forgotten node', async () => {
  let finish!: (value: TwinGetResult) => void
  rpc.handlers['twin.set'] = () =>
    new Promise<TwinGetResult>((resolve) => {
      finish = resolve
    })
  const writing = setTwin(A, { paused: true })
  forgetTwin(A)
  finish(twinValue())
  await expect(writing).rejects.toThrow()
  expect(useTwin.getState().nodes[A]).toBeUndefined()
})
it('a call that joins a running read waits for its own gate, and the re-read it asks for does not apply once the gate says no', async () => {
  const finish: Array<(value: TwinGetResult) => void> = []
  rpc.handlers['twin.get'] = () => new Promise<TwinGetResult>((resolve) => finish.push(resolve))
  const first = syncTwin(A)
  await vi.waitFor(() => expect(finish).toHaveLength(1))
  let verdict!: (ok: boolean) => void
  const gate = new Promise<boolean>((r) => (verdict = r))
  let joined = false
  const second = syncTwin(A, gate).then(() => (joined = true))
  finish[0]!(twinValue({ state: 'idle' }))
  await vi.waitFor(() => expect(finish).toHaveLength(2)) // 加入的那次要求的重读发出去了
  await new Promise((r) => setTimeout(r, 10))
  expect(joined).toBe(false) // 自己的闸门还没放行
  finish[1]!(twinValue({ state: 'paused' }))
  await new Promise((r) => setTimeout(r, 10))
  expect(useTwin.getState().nodes[A]?.value?.state).toBe('idle') // 重读的结果压着，等闸门
  verdict(false)
  await Promise.all([first, second])
  expect(joined).toBe(true)
  expect(useTwin.getState().nodes[A]?.value?.state).toBe('idle') // 闸门说这一轮作废：重读不落地
})
