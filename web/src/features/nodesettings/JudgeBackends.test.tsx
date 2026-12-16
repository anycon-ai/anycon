// 节点设置 → Twin 里的判断后端管理：agent 后端不要口令、api 后端要口令、密钥只写不读、在机器上定义的后端只读、一键用 agent、旧 daemon 不显示。
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { JudgeInfo, NodeSetConfigParams, NodeSetJudgeBackendParams } from '@/protocol'
import { mockAgent, nodeEntry, nodeInfo } from '@/test/factories'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { mockRouter } from '@/test/routerMock'
import { setRpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { useUi } from '@/stores/ui'
import i18n from '@/i18n'
import { JudgeBackends } from './JudgeBackends'
import { backendNameFor, readyOneshotAgents } from './judgeBackends'
import { chooseOption } from '@/test/select'

const navigate = vi.hoisted(() => vi.fn())
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), navigate, { node: 'nnnnnnnn' }))

const NODE = 'n'.repeat(32)
let rpc: FakeRpc
const oneshot = { env: false, interject: false, interrupt: true, resume: true, rewind: false, structured_output: false, thinking_stream: true, usage: true, oneshot: true }

function setNode(judge: JudgeInfo, opts: { capable?: boolean; agents?: ReturnType<typeof mockAgent>[] } = {}): void {
  const info = nodeInfo()
  useNodes.setState({
    byId: { [NODE]: nodeEntry({ id: NODE, info: { ...info, judge, capabilities: { ...info.capabilities, judge_backends: opts.capable !== false } }, agents: opts.agents ?? [] }) },
    order: [NODE],
    loaded: true,
  })
}
const summary = (over: Partial<JudgeInfo> = {}): JudgeInfo => ({ backends: [], daily_calls: 0, ...over })
const setCalls = () => rpc.calls.filter((c) => c.method === 'node.set_judge_backend').map((c) => c.params as NodeSetJudgeBackendParams)
const judgeOf = () => useNodes.getState().byId[NODE]!.info!.judge

beforeEach(() => {
  rpc = new FakeRpc()
  setRpc(rpc)
  useUi.setState({ toasts: [] })
})
afterEach(() => setRpc(null))

describe('judge backends: helpers', () => {
  it('names a backend after its agent and avoids taken names', () => {
    expect(backendNameFor('claude-code', [])).toBe('claude-code')
    expect(backendNameFor('claude-code', ['claude-code'])).toBe('claude-code-2')
    expect(backendNameFor('claude-code', ['claude-code', 'claude-code-2'])).toBe('claude-code-3')
    expect(backendNameFor('we ird/id', [])).toBe('we-ird-id')
    expect(backendNameFor('x'.repeat(80), []).length).toBeLessThanOrEqual(40)
  })
  it('only agents that can do one-shot calls and are ready can be used right away', () => {
    const list = [mockAgent({ id: 'a', capabilities: oneshot }), mockAgent({ id: 'b' }), mockAgent({ id: 'c', capabilities: oneshot, status: 'not_authenticated' })]
    expect(readyOneshotAgents(list).map((a) => a.id)).toEqual(['a'])
  })
})

describe('judge backends: the manager', () => {
  it('renders nothing on a node without the capability', () => {
    setNode(summary(), { capable: false })
    render(<JudgeBackends nodeId={NODE} />)
    expect(screen.queryByTestId('judge-backends')).toBeNull()
  })

  it('lists backends with kind, model, problem and which slots use them; machine-defined ones have no edit or delete', () => {
    setNode(
      summary({
        triage: 'main',
        backends: [
          { name: 'main', kind: 'agent', agent: 'claude-code', model: 'sonnet', remote_editable: true },
          { name: 'cloud', kind: 'api', format: 'anthropic', model: 'm1', problem: 'no_key', remote_editable: true },
          { name: 'local', kind: 'api', format: 'openai', model: 'm2', remote_editable: false },
          { name: 'old', kind: 'agent', agent: 'x' },
        ],
      }),
    )
    render(<JudgeBackends nodeId={NODE} />)
    const rows = screen.getAllByTestId('judge-backend')
    expect(rows).toHaveLength(4)
    expect(within(rows[0]!).getByTestId('judge-backend-slot')).toHaveTextContent('Triage')
    expect(within(rows[0]!).getByTestId('judge-backend-detail')).toHaveTextContent('Agent claude-code · sonnet')
    expect(within(rows[1]!).getByTestId('judge-backend-problem')).toHaveTextContent('No API key')
    expect(within(rows[2]!).getByTestId('judge-local')).toHaveTextContent(/Defined on the machine/)
    expect(within(rows[2]!).queryByTestId('judge-edit')).toBeNull()
    expect(within(rows[2]!).queryByTestId('judge-delete')).toBeNull()
    // 旧版本不给 remote_editable：读作只能在机器上改
    expect(within(rows[3]!).queryByTestId('judge-edit')).toBeNull()
    expect(within(rows[0]!).getByTestId('judge-edit')).toBeInTheDocument()
  })

  it('creates an agent backend without a password and updates the node store from the returned summary', async () => {
    const user = userEvent.setup()
    setNode(summary(), { agents: [mockAgent({ id: 'claude-code', label: 'Claude Code', capabilities: oneshot })] })
    const after = summary({ backends: [{ name: 'mine', kind: 'agent', agent: 'claude-code', model: 'mock-small', remote_editable: true }] })
    rpc.handlers['node.set_judge_backend'] = () => after
    render(<JudgeBackends nodeId={NODE} />)
    await user.click(screen.getByTestId('judge-add'))
    await user.type(screen.getByTestId('judge-name'), 'mine')
    expect(screen.getByTestId('judge-agent')).toHaveAttribute('data-value', 'claude-code')
    await chooseOption(user, screen.getByTestId('judge-model-select'), 'mock-small')
    await user.type(screen.getByTestId('judge-timeout'), '3m')
    await user.click(screen.getByTestId('judge-save'))
    await waitFor(() => expect(judgeOf()).toEqual(after))
    expect(setCalls()).toEqual([{ name: 'mine', kind: 'agent', agent: 'claude-code', model: 'mock-small', timeout: '3m' }])
    expect(screen.queryByTestId('owner-dialog')).toBeNull()
    expect(screen.queryByTestId('judge-form')).toBeNull()
  })

  it('lets the model be typed freely when it is not one of the agent’s models', async () => {
    const user = userEvent.setup()
    setNode(summary(), { agents: [mockAgent({ id: 'claude-code', capabilities: oneshot })] })
    rpc.handlers['node.set_judge_backend'] = () => summary()
    render(<JudgeBackends nodeId={NODE} />)
    await user.click(screen.getByTestId('judge-add'))
    await user.type(screen.getByTestId('judge-name'), 'free')
    await chooseOption(user, screen.getByTestId('judge-model-select'), '__custom')
    await user.type(screen.getByTestId('judge-model'), 'my-model')
    await user.click(screen.getByTestId('judge-save'))
    await waitFor(() => expect(setCalls()).toHaveLength(1))
    expect(setCalls()[0]!.model).toBe('my-model')
  })

  it('checks the name locally and shows the model error from the daemon at the model field', async () => {
    const user = userEvent.setup()
    setNode(summary(), { agents: [mockAgent({ id: 'claude-code', capabilities: oneshot })] })
    rpc.handlers['node.set_judge_backend'] = () => {
      throw rpcError('invalid', 'model', 'format')
    }
    render(<JudgeBackends nodeId={NODE} />)
    await user.click(screen.getByTestId('judge-add'))
    await user.type(screen.getByTestId('judge-name'), 'bad name!')
    await user.click(screen.getByTestId('judge-save'))
    expect(await screen.findByText(/Use 1 to 40 letters/)).toBeInTheDocument()
    expect(setCalls()).toHaveLength(0)
    await user.clear(screen.getByTestId('judge-name'))
    await user.type(screen.getByTestId('judge-name'), 'ok')
    await chooseOption(user, screen.getByTestId('judge-model-select'), '__custom')
    await user.type(screen.getByTestId('judge-model'), '-x')
    await user.click(screen.getByTestId('judge-save'))
    expect(await screen.findByText(/cannot contain spaces or control characters, or start with a dash/)).toBeInTheDocument()
  })

  it('an api backend asks for the node password after the node refuses, then resubmits with it; the key is never echoed', async () => {
    const user = userEvent.setup()
    setNode(summary())
    const after = summary({ backends: [{ name: 'cloud', kind: 'api', format: 'openai', model: 'gpt-x', remote_editable: true }] })
    rpc.handlers['node.set_judge_backend'] = (p) => {
      if ((p as NodeSetJudgeBackendParams).password === undefined) throw rpcError('forbidden', 'password', 'owner_required')
      return after
    }
    render(<JudgeBackends nodeId={NODE} />)
    await user.click(screen.getByTestId('judge-add'))
    await user.type(screen.getByTestId('judge-name'), 'cloud')
    await user.click(screen.getByTestId('judge-kind-api'))
    // 内容去向和密钥存放的说明
    expect(screen.getByTestId('judge-api-notice')).toHaveTextContent(/directly to this service over HTTPS, not through the hub/)
    expect(screen.getByTestId('judge-api-notice')).toHaveTextContent(/plain text/)
    await user.click(screen.getByTestId('judge-format-openai'))
    await user.type(screen.getByTestId('judge-base-url'), 'https://llm.example.com/v1')
    await user.type(screen.getByTestId('judge-model'), 'gpt-x')
    expect(screen.getByTestId('judge-api-key')).toHaveAttribute('type', 'password')
    await user.type(screen.getByTestId('judge-api-key'), 'sk-secret')
    await user.click(screen.getByTestId('judge-save'))
    const dialog = await screen.findByTestId('owner-dialog')
    await user.type(within(dialog).getByTestId('owner-password'), 'node pass')
    await user.click(within(dialog).getByTestId('owner-submit'))
    await waitFor(() => expect(judgeOf()).toEqual(after))
    expect(setCalls()).toHaveLength(2)
    expect(setCalls()[1]).toEqual({ name: 'cloud', kind: 'api', format: 'openai', base_url: 'https://llm.example.com/v1', model: 'gpt-x', api_key: 'sk-secret', password: 'node pass' })
    expect(JSON.stringify(useNodes.getState().byId[NODE])).not.toContain('sk-secret')
  })

  it('requires https and a key locally when creating an api backend', async () => {
    const user = userEvent.setup()
    setNode(summary())
    render(<JudgeBackends nodeId={NODE} />)
    await user.click(screen.getByTestId('judge-add'))
    await user.type(screen.getByTestId('judge-name'), 'cloud')
    await user.click(screen.getByTestId('judge-kind-api'))
    await user.type(screen.getByTestId('judge-base-url'), 'http://insecure.example')
    await user.type(screen.getByTestId('judge-model'), 'm')
    await user.click(screen.getByTestId('judge-save'))
    expect(await screen.findByText(/must start with https/)).toBeInTheDocument()
    expect(screen.getByText(/Enter the API key/)).toBeInTheDocument()
    expect(setCalls()).toHaveLength(0)
  })

  it('editing an api backend re-enters address and key (they are never prefilled) and shows key_required at the key', async () => {
    const user = userEvent.setup()
    setNode(summary({ backends: [{ name: 'cloud', kind: 'api', format: 'anthropic', model: 'm1', remote_editable: true }] }))
    rpc.handlers['node.set_judge_backend'] = (p) => {
      const params = p as NodeSetJudgeBackendParams
      if (params.password === undefined) throw rpcError('forbidden', 'password', 'owner_required')
      throw rpcError('invalid', 'api_key', 'key_required')
    }
    render(<JudgeBackends nodeId={NODE} />)
    await user.click(screen.getByTestId('judge-edit'))
    expect(screen.getByTestId('judge-base-url')).toHaveValue('')
    expect(screen.getByTestId('judge-api-key')).toHaveValue('')
    expect(screen.getByTestId('judge-model')).toHaveValue('m1')
    expect(screen.queryByTestId('judge-name')).toBeNull()
    await user.type(screen.getByTestId('judge-base-url'), 'https://other.example')
    await user.click(screen.getByTestId('judge-save'))
    await user.type(await screen.findByTestId('owner-password'), 'pw')
    await user.click(screen.getByTestId('owner-submit'))
    expect(await screen.findByText(/Enter the API key again/)).toBeInTheDocument()
    // 留空密钥时不发 api_key
    expect(setCalls()[1]!.api_key).toBeUndefined()
    expect(setCalls()[1]!.base_url).toBe('https://other.example')
  })

  it('editing prefills the timeout, effort and max output tokens the node reports, and sends them back', async () => {
    const user = userEvent.setup()
    setNode(summary({ backends: [{ name: 'cloud', kind: 'api', format: 'anthropic', model: 'm1', remote_editable: true, timeout_ms: 45_000, effort: 'high', max_output_tokens: 4096 }] }))
    rpc.handlers['node.set_judge_backend'] = (p) => {
      if ((p as NodeSetJudgeBackendParams).password === undefined) throw rpcError('forbidden', 'password', 'owner_required')
      return summary()
    }
    render(<JudgeBackends nodeId={NODE} />)
    await user.click(screen.getByTestId('judge-edit'))
    expect(screen.getByTestId('judge-timeout')).toHaveValue('45s')
    expect(screen.getByTestId('judge-effort')).toHaveAttribute('data-value', 'high')
    expect(screen.getByTestId('judge-max-tokens')).toHaveValue(4096)
    expect(screen.queryByTestId('judge-edit-note')).toBeNull()
    expect(screen.getByTestId('judge-base-url')).toHaveValue('')
    expect(screen.getByTestId('judge-api-key')).toHaveValue('')
    await user.type(screen.getByTestId('judge-base-url'), 'https://x.example')
    await user.click(screen.getByTestId('judge-save'))
    await user.type(await screen.findByTestId('owner-password'), 'pw')
    await user.click(screen.getByTestId('owner-submit'))
    await waitFor(() => expect(setCalls()).toHaveLength(2))
    expect(setCalls()[1]).toMatchObject({ timeout: '45s', effort: 'high', max_output_tokens: 4096, model: 'm1' })
  })

  it('editing an agent backend prefills its timeout; an old node that does not report it gets the reset note', async () => {
    const user = userEvent.setup()
    setNode(summary({ backends: [{ name: 'a', kind: 'agent', agent: 'claude-code', remote_editable: true, timeout_ms: 300_000 }] }), { agents: [mockAgent({ id: 'claude-code', capabilities: oneshot })] })
    const { unmount } = render(<JudgeBackends nodeId={NODE} />)
    await user.click(screen.getByTestId('judge-edit'))
    expect(screen.getByTestId('judge-timeout')).toHaveValue('5m')
    expect(screen.queryByTestId('judge-edit-note')).toBeNull()
    unmount()
    setNode(summary({ backends: [{ name: 'a', kind: 'agent', agent: 'claude-code', remote_editable: true }] }), { agents: [mockAgent({ id: 'claude-code', capabilities: oneshot })] })
    render(<JudgeBackends nodeId={NODE} />)
    await user.click(screen.getByTestId('judge-edit'))
    expect(screen.getByTestId('judge-timeout')).toHaveValue('')
    expect(screen.getByTestId('judge-edit-note')).toHaveTextContent('does not report the backend’s timeout')
  })

  it('the API key field keeps password managers out, like the unlock password field', async () => {
    const user = userEvent.setup()
    setNode(summary(), { agents: [] })
    render(<JudgeBackends nodeId={NODE} />)
    await user.click(screen.getByTestId('judge-add'))
    await user.click(screen.getByTestId('judge-kind-api'))
    const key = screen.getByTestId('judge-api-key')
    expect(key).toHaveAttribute('type', 'password')
    expect(key).toHaveAttribute('autocomplete', 'off')
    expect(key).toHaveAttribute('data-1p-ignore')
    expect(key).toHaveAttribute('data-lpignore', 'true')
  })

  it('deletes a backend after confirming, saying which choices it clears', async () => {
    const user = userEvent.setup()
    setNode(summary({ triage: 'main', backends: [{ name: 'main', kind: 'agent', agent: 'a', remote_editable: true }] }))
    const after = summary()
    rpc.handlers['node.delete_judge_backend'] = () => after
    render(<JudgeBackends nodeId={NODE} />)
    await user.click(screen.getByTestId('judge-delete'))
    expect(screen.getByTestId('judge-delete-dialog')).toHaveTextContent(/currently used for: Triage/)
    await user.click(screen.getByTestId('judge-delete-confirm'))
    await waitFor(() => expect(judgeOf()).toEqual(after))
    expect(rpc.calls.find((c) => c.method === 'node.delete_judge_backend')!.params).toEqual({ name: 'main' })
  })

  it('zero-config: one click creates an agent backend named after the agent and selects it for triage', async () => {
    const user = userEvent.setup()
    setNode(summary(), { agents: [mockAgent({ id: 'claude-code', label: 'Claude Code', capabilities: oneshot }), mockAgent({ id: 'other', label: 'Other' })] })
    const after = summary({ backends: [{ name: 'claude-code', kind: 'agent', agent: 'claude-code', remote_editable: true }] })
    rpc.handlers['node.set_judge_backend'] = () => after
    rpc.handlers['node.set_config'] = () => ({ items: [] })
    rpc.handlers['node.info'] = () => ({ ...nodeInfo(), judge: { ...after, triage: 'claude-code' }, capabilities: { ...nodeInfo().capabilities, judge_backends: true } })
    render(<JudgeBackends nodeId={NODE} />)
    expect(screen.queryByTestId('judge-quick-other')).toBeNull()
    await user.click(screen.getByTestId('judge-quick-claude-code'))
    await waitFor(() => expect(judgeOf()?.triage).toBe('claude-code'))
    expect(setCalls()).toEqual([{ name: 'claude-code', kind: 'agent', agent: 'claude-code' }])
    expect((rpc.calls.find((c) => c.method === 'node.set_config')!.params as NodeSetConfigParams).changes).toEqual([{ key: 'judge.triage', value: 'claude-code' }])
  })

  it('zero-config: the new backend reaches the store only after judge.triage is written, so the settings form reloads once with both', async () => {
    const user = userEvent.setup()
    setNode(summary(), { agents: [mockAgent({ id: 'claude-code', label: 'Claude Code', capabilities: oneshot })] })
    const after = summary({ backends: [{ name: 'claude-code', kind: 'agent', agent: 'claude-code', remote_editable: true }] })
    let backendsWhenTriageWritten = -1
    rpc.handlers['node.set_judge_backend'] = () => after
    rpc.handlers['node.set_config'] = () => {
      backendsWhenTriageWritten = judgeOf()?.backends.length ?? -1
      return { items: [] }
    }
    rpc.handlers['node.info'] = () => ({ ...nodeInfo(), judge: { ...after, triage: 'claude-code' }, capabilities: { ...nodeInfo().capabilities, judge_backends: true } })
    render(<JudgeBackends nodeId={NODE} />)
    await user.click(screen.getByTestId('judge-quick-claude-code'))
    await waitFor(() => expect(judgeOf()?.triage).toBe('claude-code'))
    expect(backendsWhenTriageWritten).toBe(0)
  })

  it('zero-config: when choosing the backend for triage fails, the backend stays, says so, and offers “use it for triage” until it works', async () => {
    const user = userEvent.setup()
    setNode(summary(), { agents: [mockAgent({ id: 'claude-code', label: 'Claude Code', capabilities: oneshot })] })
    const after = summary({ backends: [{ name: 'claude-code', kind: 'agent', agent: 'claude-code', remote_editable: true }] })
    let fail = true
    rpc.handlers['node.set_judge_backend'] = () => after
    rpc.handlers['node.set_config'] = () => {
      if (fail) throw rpcError('forbidden', 'judge.triage', 'env_override')
      return { items: [] }
    }
    rpc.handlers['node.info'] = () => ({ ...nodeInfo(), judge: { ...after, triage: 'claude-code' }, capabilities: { ...nodeInfo().capabilities, judge_backends: true } })
    render(<JudgeBackends nodeId={NODE} />)
    await user.click(screen.getByTestId('judge-quick-claude-code'))
    const card = await screen.findByTestId('judge-finish')
    expect(card).toHaveTextContent('“claude-code” was added, but it is not chosen for triage yet')
    expect(screen.getByTestId('judge-backend')).toHaveAttribute('data-name', 'claude-code')
    expect(screen.queryByTestId('judge-quick')).toBeNull()
    expect(rpc.calls.some((c) => c.method === 'node.delete_judge_backend')).toBe(false) // 不回滚
    // 再失败一次：入口还在
    await user.click(screen.getByTestId('judge-finish-use'))
    await waitFor(() => expect(rpc.calls.filter((c) => c.method === 'node.set_config')).toHaveLength(2))
    expect(screen.getByTestId('judge-finish')).toBeInTheDocument()
    fail = false
    await user.click(screen.getByTestId('judge-finish-use'))
    await waitFor(() => expect(screen.queryByTestId('judge-finish')).toBeNull())
    expect(judgeOf()?.triage).toBe('claude-code')
    expect(setCalls()).toHaveLength(1)
  })

  it('zero-config success text says only what is true: triage, and the other positions follow it unless set', () => {
    const text = i18n.t('judgeBackends.quickDone', { agent: 'Claude Code' })
    expect(text).toBe('Claude Code is now the triage backend. Rule extraction and the advisor use it too, unless you chose another backend for them.')
  })

  it('zero-config is not offered when a backend exists or no ready one-shot agent exists', () => {
    setNode(summary({ backends: [{ name: 'x', kind: 'agent', agent: 'a', remote_editable: true }] }), { agents: [mockAgent({ id: 'claude-code', capabilities: oneshot })] })
    const { unmount } = render(<JudgeBackends nodeId={NODE} />)
    expect(screen.queryByTestId('judge-quick')).toBeNull()
    unmount()
    setNode(summary(), { agents: [mockAgent({ id: 'claude-code', capabilities: oneshot, status: 'not_installed' })] })
    render(<JudgeBackends nodeId={NODE} />)
    expect(screen.queryByTestId('judge-quick')).toBeNull()
    expect(screen.getByTestId('judge-empty')).toBeInTheDocument()
  })
})
