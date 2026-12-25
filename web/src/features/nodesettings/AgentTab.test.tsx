// 节点设置 → Agent 卡片里的「Agent 设置」：按 agent 的配置键（agents.<id>.*，ADR-64），和「限制」同一个表单、同一对
// node.get_config / node.set_config；每张卡片只显示自己那个 agent 的键，和新会话的默认选项分开保存。
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import type { ConfigChange, ConfigItem, NodeSetConfigParams } from '@/protocol'
import { codexAgent, codexNotAuthenticated, mockAgent, nodeEntry, nodeInfo } from '@/test/factories'
import { FakeRpc } from '@/test/fakeRpc'
import { setRpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { usePrefs } from '@/stores/prefs'
import { AgentTab } from './AgentTab'

const NODE = 'n'.repeat(32)
let rpc: FakeRpc
let items: ConfigItem[]

const timeout = (key: string, value: string): ConfigItem => ({ key, value, kind: 'duration', editable: 'any', env_override: false, min: 10_000, max: 3_600_000 })

beforeEach(() => {
  items = [
    { key: 'sessions.max_concurrent', value: 3, kind: 'int', editable: 'any', env_override: false, min: 1, max: 32 },
    timeout('agents.mock.start_timeout', '2m'),
    timeout('agents.codex.start_timeout', '5m'),
    timeout('agents.acp.opencode.start_timeout', '2m'),
  ]
  rpc = new FakeRpc()
  setRpc(rpc)
  rpc.handlers['node.get_config'] = () => ({ items })
  rpc.handlers['node.set_config'] = (p) => {
    for (const ch of (p as NodeSetConfigParams).changes as ConfigChange[]) items = items.map((i) => (i.key === ch.key ? { ...i, value: ch.value } : i))
    return { items }
  }
  usePrefs.setState({ agentCollapsed: [] })
  useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, agents: [mockAgent(), codexAgent()] }) }, order: [NODE], loaded: true })
})
afterEach(() => setRpc(null))

const card = (id: string) => screen.getAllByTestId('agent-card').find((c) => c.querySelector(`[data-agent="${id}"]`))!

describe('node settings: per-agent settings on the Agent tab', () => {
  it('each card shows only its own agent’s settings, with the value in effect and the allowed range', async () => {
    render(<AgentTab nodeId={NODE} />)
    const mock = await within(card('mock')).findByTestId('limit-agents.mock.start_timeout')
    expect(mock).toHaveValue('2m')
    expect(within(card('mock')).getByText('Agent settings')).toBeInTheDocument()
    expect(within(card('mock')).getByLabelText('Start timeout')).toBe(mock)
    expect(within(card('mock')).getByText(/10s to 1h/)).toBeInTheDocument()
    expect(within(card('codex')).getByTestId('limit-agents.codex.start_timeout')).toHaveValue('5m')
    // 别的 agent 的键、节点级的键都不在卡片里
    expect(within(card('mock')).queryByTestId('limit-agents.codex.start_timeout')).toBeNull()
    expect(screen.queryByTestId('limit-sessions.max_concurrent')).toBeNull()
    expect(screen.queryByTestId('limit-agents.acp.opencode.start_timeout')).toBeNull()
  })

  it('saves with node.set_config, apart from the new-session defaults', async () => {
    const user = userEvent.setup()
    render(<AgentTab nodeId={NODE} />)
    const input = await within(card('mock')).findByTestId('limit-agents.mock.start_timeout')
    expect(screen.getByTestId('agent-config-mock-save')).toBeDisabled()
    await user.clear(input)
    await user.type(input, '5m')
    expect(screen.getByTestId('agent-config-mock-save')).toBeEnabled()
    expect(within(card('mock')).getByTestId('agent-defaults-save')).toBeDisabled()
    await user.click(screen.getByTestId('agent-config-mock-save'))
    await waitFor(() => expect(rpc.methods()).toContain('node.set_config'))
    expect(rpc.calls.find((c) => c.method === 'node.set_config')?.params).toEqual({ changes: [{ key: 'agents.mock.start_timeout', value: '5m' }], extended: true })
    expect(rpc.methods()).not.toContain('node.set_agent_defaults')
    await waitFor(() => expect(screen.getByTestId('agent-config-mock-save')).toBeDisabled())
  })

  it('refuses a value outside the range before sending anything', async () => {
    const user = userEvent.setup()
    render(<AgentTab nodeId={NODE} />)
    const input = await within(card('mock')).findByTestId('limit-agents.mock.start_timeout')
    await user.clear(input)
    await user.type(input, '5s')
    expect(screen.getByTestId('agent-config-mock-save')).toBeDisabled()
    // 本地检查的错误等离开输入框才显示
    await user.tab()
    expect(within(card('mock')).getByTestId('limit-error-agents.mock.start_timeout')).toHaveTextContent('between 10s and 1h')
    expect(screen.getByTestId('agent-config-mock-save')).toBeDisabled()
  })

  it('shows nothing extra when the node lists no settings for the agent (an older daemon)', async () => {
    items = [{ key: 'sessions.max_concurrent', value: 3, kind: 'int', editable: 'any', env_override: false, min: 1, max: 32 }]
    render(<AgentTab nodeId={NODE} />)
    await waitFor(() => expect(rpc.methods()).toContain('node.get_config'))
    expect(screen.queryByText('Agent settings')).toBeNull()
    expect(screen.queryByTestId('agent-config-mock-tab')).toBeNull()
    expect(within(card('mock')).getByTestId('agent-defaults-save')).toBeInTheDocument()
  })
})

describe('node settings: agents that are not installed', () => {
  const missing = codexAgent({ status: 'not_installed', version: null, path: null, issue: { code: 'not_installed', message: 'the `codex` command was not found', hint: 'npm i -g @openai/codex' } })

  it('folds them into a collapsed group below the cards, with no warning card; expanding shows the install command', async () => {
    const user = userEvent.setup()
    useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, agents: [mockAgent(), missing] }) } })
    render(<AgentTab nodeId={NODE} />)
    expect(screen.getAllByTestId('agent-card')).toHaveLength(1)
    expect(screen.queryByTestId('agent-issue')).toBeNull()
    expect(screen.getByTestId('agents-not-installed-toggle')).toHaveTextContent('Not installed (1)')
    expect(screen.queryByText('npm i -g @openai/codex')).toBeNull()
    await user.click(screen.getByTestId('agents-not-installed-toggle'))
    const row = screen.getByTestId('agent-missing')
    expect(row).toHaveTextContent('Codex')
    expect(row).toHaveTextContent('the `codex` command was not found')
    expect(within(row).getByText('npm i -g @openai/codex')).toBeInTheDocument()
  })

  it('the group starts open when no agent is installed at all', () => {
    useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, agents: [missing] }) } })
    render(<AgentTab nodeId={NODE} />)
    expect(screen.queryByTestId('agent-card')).toBeNull()
    expect(screen.getByTestId('agent-missing')).toBeInTheDocument()
  })

  it('collapses per agent: the head keeps name, status and driver, the body is hidden, the choice is remembered and restored', async () => {
    const user = userEvent.setup()
    const { unmount } = render(<AgentTab nodeId={NODE} />)
    const mock = card('mock')
    const toggle = within(mock).getByTestId('agent-toggle')
    // 默认展开
    expect(toggle).toHaveAttribute('aria-expanded', 'true')
    expect(within(mock).getByTestId('agent-defaults-save')).toBeVisible()
    await user.click(toggle)
    expect(toggle).toHaveAttribute('aria-expanded', 'false')
    expect(within(mock).getByTestId('agent-defaults-save')).not.toBeVisible()
    expect(within(mock).getByTestId('agent-status')).toBeVisible()
    expect(toggle).toHaveTextContent(mockAgent().label)
    // 另一张卡不受影响
    expect(within(card('codex')).getByTestId('agent-defaults-save')).toBeVisible()
    expect(usePrefs.getState().agentCollapsed).toEqual([`${NODE}:mock`])
    unmount()
    render(<AgentTab nodeId={NODE} />)
    expect(within(card('mock')).getByTestId('agent-toggle')).toHaveAttribute('aria-expanded', 'false')
    await user.click(within(card('mock')).getByTestId('agent-toggle'))
    expect(usePrefs.getState().agentCollapsed).toEqual([])
    expect(within(card('mock')).getByTestId('agent-defaults-save')).toBeVisible()
  })

  it('keeps an unsaved Agent settings edit through collapse and expand', async () => {
    const user = userEvent.setup()
    render(<AgentTab nodeId={NODE} />)
    const input = await within(card('mock')).findByTestId('limit-agents.mock.start_timeout')
    await user.clear(input)
    await user.type(input, '7m')
    await user.click(within(card('mock')).getByTestId('agent-toggle'))
    expect(input).not.toBeVisible()
    await user.click(within(card('mock')).getByTestId('agent-toggle'))
    expect(within(card('mock')).getByTestId('limit-agents.mock.start_timeout')).toHaveValue('7m')
    expect(screen.getByTestId('agent-config-mock-save')).toBeEnabled()
  })

  it('marks unsaved default options in the head only while collapsed', async () => {
    const user = userEvent.setup()
    render(<AgentTab nodeId={NODE} />)
    const c = card('codex')
    await user.click(within(c).getByTestId('default-codex-mode'))
    await user.click(await screen.findByTestId('default-codex-mode-auto_review'))
    expect(within(c).queryByTestId('agent-unsaved')).toBeNull()
    await user.click(within(c).getByTestId('agent-toggle'))
    expect(within(c).getByTestId('agent-unsaved')).toHaveTextContent('Unsaved')
    await user.click(within(c).getByTestId('agent-toggle'))
    expect(within(c).queryByTestId('agent-unsaved')).toBeNull()
    expect(within(c).getByTestId('default-codex-mode')).toHaveAttribute('data-value', 'auto_review')
  })

  it('marks unsaved Agent settings in the head while collapsed', async () => {
    const user = userEvent.setup()
    render(<AgentTab nodeId={NODE} />)
    const c = card('mock')
    const input = await within(c).findByTestId('limit-agents.mock.start_timeout')
    await user.clear(input)
    await user.type(input, '7m')
    expect(within(c).queryByTestId('agent-unsaved')).toBeNull()
    await user.click(within(c).getByTestId('agent-toggle'))
    expect(within(c).getByTestId('agent-unsaved')).toBeVisible()
  })

  it('points the toggle’s aria-controls at the body', () => {
    render(<AgentTab nodeId={NODE} />)
    const c = card('mock')
    const body = document.getElementById(within(c).getByTestId('agent-toggle').getAttribute('aria-controls')!)
    expect(body).not.toBeNull()
    expect(body).toContainElement(within(c).getByTestId('agent-defaults-save'))
  })

  it('collapses a card that has an issue, too', async () => {
    const user = userEvent.setup()
    useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, agents: [codexNotAuthenticated()] }) }, order: [NODE], loaded: true })
    render(<AgentTab nodeId={NODE} />)
    expect(screen.getByTestId('agent-issue')).toBeVisible()
    await user.click(screen.getByTestId('agent-toggle'))
    expect(screen.getByTestId('agent-issue')).not.toBeVisible()
    expect(screen.getByTestId('agent-status')).toBeVisible()
  })
})

describe('node settings: account usage on the Agent tab', () => {
  const info = nodeInfo({ capabilities: { ...nodeInfo().capabilities, agent_usage: true } })
  const usage = [{ id: 'mock', updated_at_ms: 1, limits: [{ window_minutes: 300, used_percent: 19 }, { window_minutes: 10_080, used_percent: 55 }] }]
  const mount = (over: Partial<Parameters<typeof nodeEntry>[0]> = {}) => {
    useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, synced: true, info, usage, agents: [mockAgent(), codexAgent()], ...over }) }, order: [NODE], loaded: true })
    render(<AgentTab nodeId={NODE} />)
  }

  it('is on every card, also on a collapsed one, and says so when an account has none', () => {
    usePrefs.setState({ agentCollapsed: ['mock'] })
    mount()
    const bars = within(card('mock')).getAllByRole('progressbar')
    expect(bars.map((b) => b.getAttribute('aria-valuenow'))).toEqual(['19', '55'])
    for (const b of bars) expect(b).toBeVisible()
    expect(within(card('codex')).getByTestId('agent-usage-none')).toHaveTextContent('No usage limits reported')
  })

  it('says nothing about usage for an older node or an agent that is not ready', () => {
    mount({ info: nodeInfo(), usage: undefined, agents: [mockAgent()] })
    expect(screen.queryByTestId('agent-usage-none')).toBeNull()
  })

  it('“Re-detect” also asks the node to read the usage again', async () => {
    const user = userEvent.setup()
    rpc.handlers['agent.list'] = () => ({ agents: [mockAgent(), codexAgent()], etag: 'e2' })
    rpc.handlers['agent.usage'] = () => ({ agents: [{ id: 'mock', updated_at_ms: 2, limits: [{ window_minutes: 300, used_percent: 24 }] }] })
    mount()
    await user.click(screen.getByTestId('agents-refresh'))
    await waitFor(() => expect(rpc.calls.find((c) => c.method === 'agent.usage')?.params).toEqual({ refresh: true }))
    await waitFor(() => expect(within(card('mock')).getByRole('progressbar')).toHaveAttribute('aria-valuenow', '24'))
  })
})
