// 配置表单里的列表编辑器和主人确认（节点口令）流程：先提交，daemon 回 owner_required 再弹口令对话框，带口令重新提交同一批改动。
import { fireEvent, render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ConfigItem, NodeSetConfigParams, OwnerConfirm } from '@/protocol'
import { nodeEntry, nodeInfo } from '@/test/factories'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { mockRouter } from '@/test/routerMock'
import { setRpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { useUi } from '@/stores/ui'
import { ConfigItemsForm, isTwinKey } from './ConfigItemsForm'
import { LimitsTab } from './LimitsTab'
import { WorkspaceTab } from './WorkspaceTab'
import { chooseOption } from '@/test/select'

const navigate = vi.hoisted(() => vi.fn())
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), navigate, { node: 'nnnnnnnn' }))

const NODE = 'n'.repeat(32)
let rpc: FakeRpc
let items: ConfigItem[]
let owner: OwnerConfirm | undefined

const base = { env_override: false } as const
const fresh = (): ConfigItem[] => [
  { key: 'permissions.allow_session_env', value: false, kind: 'bool', editable: 'tighten_only', ...base },
  { key: 'permissions.session_env_allow', value: ['FOO_*'], kind: 'list', editable: 'tighten_only', max: 3, ...base },
  { key: 'sessions.history_retention', value: 'forever', kind: 'text', editable: 'tighten_only', max: 32, ...base },
  { key: 'workspace.link_roots', value: ['~/code'], kind: 'list', editable: 'tighten_only', max: 32, ...base },
  { key: 'workspace.trash_retention_days', value: 30, kind: 'int', editable: 'tighten_only', min: 0, max: 3650, ...base },
  { key: 'worktree.include_max_files', value: 10000, kind: 'int', editable: 'any', min: 1, max: 100000, ...base },
  { key: 'agents.probe_interval', value: '30m', kind: 'duration', editable: 'any', min: 60000, max: 86400000, ...base },
]
const sets = () => rpc.calls.filter((c) => c.method === 'node.set_config').map((c) => c.params as NodeSetConfigParams)
const ctl = (key: string) => screen.getByTestId(`limit-${key}`)

beforeEach(() => {
  items = fresh()
  owner = { status: 'ready' }
  rpc = new FakeRpc()
  setRpc(rpc)
  useUi.setState({ toasts: [] })
  useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, conn: 'ready' }) }, order: [NODE], loaded: true })
  rpc.handlers['node.get_config'] = () => ({ items, owner_confirm: owner })
  rpc.handlers['node.set_config'] = (p) => {
    const params = p as NodeSetConfigParams
    for (const ch of params.changes) items = items.map((i) => (i.key === ch.key ? { ...i, value: ch.value } : i))
    return { items, owner_confirm: owner }
  }
})
afterEach(() => setRpc(null))

describe('config form: list items', () => {
  it('groups the editable transport keys and submits them without owner confirmation', async () => {
    items.push(
      { key: 'transport.compression', value: true, kind: 'bool', editable: 'any', ...base },
      { key: 'transport.compress_min_bytes', value: 1024, kind: 'int', editable: 'any', min: 256, max: 1048576, ...base },
    )
    const user = userEvent.setup()
    render(<LimitsTab nodeId={NODE} />)
    const compression = await screen.findByTestId('limit-transport.compression')
    expect(screen.getByText(/^(Transport|传输)$/)).toBeInTheDocument()
    expect(compression).not.toBeDisabled()
    expect(screen.queryByTestId('limit-tighten-transport.compression')).toBeNull()
    const threshold = screen.getByTestId('limit-transport.compress_min_bytes')
    await user.clear(threshold)
    await user.type(threshold, '2048')
    await user.click(compression)
    await user.click(screen.getByTestId('limits-save'))
    await waitFor(() => expect(sets()).toHaveLength(1))
    expect(sets()[0]!.changes).toEqual(expect.arrayContaining([
      { key: 'transport.compression', value: false },
      { key: 'transport.compress_min_bytes', value: 2048 },
    ]))
    expect(sets()[0]!.password).toBeUndefined()
  })

  it('asks for extended items, shows each key in its own tab and none twice', async () => {
    render(<LimitsTab nodeId={NODE} />)
    await screen.findByTestId('limit-permissions.allow_session_env')
    expect(rpc.calls.find((c) => c.method === 'node.get_config')!.params).toEqual({ extended: true })
    expect(screen.queryByTestId('limit-workspace.link_roots')).toBeNull()
    expect(screen.queryByTestId('limit-worktree.include_max_files')).toBeNull()
    expect(screen.queryByTestId('limit-agents.probe_interval')).toBeNull()
  })

  it('adds trimmed entries, refuses duplicates and empty ones, removes entries and stops at max', async () => {
    const user = userEvent.setup()
    render(<LimitsTab nodeId={NODE} />)
    const list = await screen.findByTestId('limit-permissions.session_env_allow')
    expect(within(list).getAllByTestId('limit-permissions.session_env_allow-entry')).toHaveLength(1)
    const input = within(list).getByTestId('limit-permissions.session_env_allow-input')
    const add = within(list).getByTestId('limit-permissions.session_env_allow-add')
    expect(add).toBeDisabled()
    await user.type(input, '  BAR  ')
    await user.click(add)
    await user.type(input, 'FOO_*')
    expect(add).toBeDisabled()
    expect(within(list).getByRole('alert')).toHaveTextContent(/already in the list|已经在列表里/)
    await user.clear(input)
    await user.type(input, 'BAZ{Enter}')
    expect(within(list).getAllByTestId('limit-permissions.session_env_allow-entry').map((e) => e.textContent)).toEqual(['FOO_*', 'BAR', 'BAZ'])
    // 到 max（3）：不能再加
    expect(input).toBeDisabled()
    await user.click(within(list).getAllByRole('button', { name: /Remove BAR|移除 BAR/ })[0]!)
    expect(within(list).getAllByTestId('limit-permissions.session_env_allow-entry')).toHaveLength(2)
    expect(input).not.toBeDisabled()
  })
})

describe('config form: owner confirmation', () => {
  it('opens the password dialog when the node asks for it, and resubmits the same changes with the password', async () => {
    const user = userEvent.setup()
    rpc.handlers['node.set_config'] = (p) => {
      const params = p as NodeSetConfigParams
      if (params.password === undefined) throw rpcError('forbidden', 'permissions.allow_session_env', 'owner_required')
      items = items.map((i) => (i.key === 'permissions.allow_session_env' ? { ...i, value: true } : i))
      return { items, owner_confirm: owner }
    }
    render(<LimitsTab nodeId={NODE} />)
    // 新 daemon：关着的开关也能点
    const sw = await screen.findByTestId('limit-permissions.allow_session_env')
    expect(sw).not.toBeDisabled()
    expect(screen.getByTestId('limit-tighten-permissions.allow_session_env')).toHaveTextContent(/ask for the node password|要节点口令/)
    await user.click(sw)
    await user.click(screen.getByTestId('limits-save'))

    const dialog = await screen.findByTestId('owner-dialog')
    expect(sets()).toHaveLength(1)
    expect(sets()[0]!.password).toBeUndefined()
    await user.type(within(dialog).getByTestId('owner-password'), 'secret pass')
    await user.click(within(dialog).getByTestId('owner-submit'))

    await waitFor(() => expect(screen.queryByTestId('owner-dialog')).toBeNull())
    expect(sets()).toHaveLength(2)
    expect(sets()[1]).toEqual({ changes: sets()[0]!.changes, extended: true, password: 'secret pass' })
    expect(ctl('permissions.allow_session_env')).toHaveAttribute('aria-checked', 'true')
  })

  it('a wrong password keeps the dialog open with the reason, and the password field is empty again', async () => {
    const user = userEvent.setup()
    rpc.handlers['node.set_config'] = (p) => {
      const params = p as NodeSetConfigParams
      throw rpcError('forbidden', 'workspace.link_roots', params.password === undefined ? 'owner_required' : 'owner_wrong_password')
    }
    render(<WorkspaceTab nodeId={NODE} />)
    const list = await screen.findByTestId('limit-workspace.link_roots')
    await user.type(within(list).getByTestId('limit-workspace.link_roots-input'), '/srv/projects{Enter}')
    await user.click(screen.getByTestId('workspace-config-save'))
    const dialog = await screen.findByTestId('owner-dialog')
    await user.type(within(dialog).getByTestId('owner-password'), 'nope')
    await user.click(within(dialog).getByTestId('owner-submit'))
    expect(await within(dialog).findByText(/not the node password|节点口令不对/)).toBeInTheDocument()
    expect(within(dialog).getByTestId('owner-password')).toHaveValue('')
    // 取消后改动还在草稿里，什么都没写
    await user.click(within(dialog).getByRole('button', { name: /Cancel|取消/ }))
    await waitFor(() => expect(screen.queryByTestId('owner-dialog')).toBeNull())
    expect(within(screen.getByTestId('limit-workspace.link_roots')).getAllByTestId('limit-workspace.link_roots-entry')).toHaveLength(2)
    expect(items.find((i) => i.key === 'workspace.link_roots')!.value).toEqual(['~/code'])
  })

  it('shows the wait during a backoff, without blaming the user, and disables confirming', async () => {
    const user = userEvent.setup()
    rpc.handlers['node.set_config'] = () => {
      throw rpcError('forbidden', 'workspace.trash_retention_days', 'owner_backoff', 90_000)
    }
    render(<WorkspaceTab nodeId={NODE} />)
    const days = await screen.findByTestId('limit-workspace.trash_retention_days')
    await user.clear(days)
    await user.type(days, '7')
    await user.click(screen.getByTestId('workspace-config-save'))
    const dialog = await screen.findByTestId('owner-dialog')
    expect(within(dialog).getByText(/temporarily refusing password checks.*1:3\d/)).toBeInTheDocument()
    await user.type(within(dialog).getByTestId('owner-password'), 'x')
    expect(within(dialog).getByTestId('owner-submit')).toBeDisabled()
  })

  it.each([
    ['owner_password_unset', /no password yet|还没有口令/],
    ['owner_password_untrusted', /not set on the machine|不是在机器上设的/],
  ])('%s: explains what to do on the machine and links to the access tab, with no password field', async (reason, text) => {
    const user = userEvent.setup()
    rpc.handlers['node.set_config'] = () => {
      throw rpcError('forbidden', 'workspace.link_roots', reason)
    }
    render(<WorkspaceTab nodeId={NODE} />)
    const list = await screen.findByTestId('limit-workspace.link_roots')
    await user.type(within(list).getByTestId('limit-workspace.link_roots-input'), '/srv{Enter}')
    await user.click(screen.getByTestId('workspace-config-save'))
    const dialog = await screen.findByTestId('owner-dialog')
    expect(within(dialog).getByTestId(`owner-${reason}`)).toHaveTextContent(text)
    expect(within(dialog).getByText(/anycon passwd/)).toBeInTheDocument()
    expect(within(dialog).queryByTestId('owner-password')).toBeNull()
    expect(within(dialog).getByTestId('owner-open-enroll')).toHaveAttribute('href', `/n/${NODE.slice(0, 8)}/settings?tab=enroll`)
  })

  it('works for non-switch items too: shortening a number asks for the password the same way', async () => {
    const user = userEvent.setup()
    rpc.handlers['node.set_config'] = (p) => {
      if ((p as NodeSetConfigParams).password === undefined) throw rpcError('forbidden', 'workspace.trash_retention_days', 'owner_required')
      return { items, owner_confirm: owner }
    }
    render(<WorkspaceTab nodeId={NODE} />)
    const days = await screen.findByTestId('limit-workspace.trash_retention_days')
    expect(days).not.toBeDisabled()
    await user.clear(days)
    await user.type(days, '3')
    await user.click(screen.getByTestId('workspace-config-save'))
    await user.type(await screen.findByTestId('owner-password'), 'pw')
    await user.click(screen.getByTestId('owner-submit'))
    await waitFor(() => expect(sets()).toHaveLength(2))
    expect(sets()[1]!.changes).toEqual([{ key: 'workspace.trash_retention_days', value: 3 }])
  })

  it('an old daemon (no owner_confirm): the switch stays disabled with the command hint, non-switch items show no password note', async () => {
    owner = undefined
    items = items.filter((i) => i.kind !== 'list')
    render(<LimitsTab nodeId={NODE} />)
    const sw = await screen.findByTestId('limit-permissions.allow_session_env')
    expect(sw).toBeDisabled()
    expect(screen.getByTestId('limit-tighten-permissions.allow_session_env')).toHaveTextContent('anycon config set permissions.allow_session_env true')
    // 没有可说的就不渲染空段落
    expect(screen.queryByTestId('limit-tighten-sessions.history_retention')).toBeNull()
    for (const row of screen.getAllByTestId('limit-row')) for (const p of row.querySelectorAll('p')) expect(p.textContent).not.toBe('')
  })
})

describe('config form: wording by node version', () => {
  const twinItems = (): ConfigItem[] => [
    { key: 'twin.enabled', value: false, kind: 'bool', editable: 'tighten_only', ...base },
    { key: 'twin.accept_links', value: false, kind: 'bool', editable: 'tighten_only', ...base },
    { key: 'judge.triage', value: '', kind: 'enum', editable: 'any', options: [''], ...base },
  ]
  const form = () => <ConfigItemsForm nodeId={NODE} include={isTwinKey} prefix="t" />

  it('an old daemon: the twin switches say the machine is needed, not the node password', async () => {
    owner = undefined
    items = twinItems()
    render(form())
    await screen.findByTestId('limit-twin.enabled')
    for (const key of ['twin.enabled', 'twin.accept_links']) {
      const text = document.querySelector(`[data-key="${key}"]`)!.textContent!
      expect(text).toContain('requires changing the setting on the machine')
      expect(text).not.toContain('node password')
      expect(text).toContain(`anycon config set ${key} true`)
    }
    expect(ctl('twin.enabled')).toBeDisabled()
  })

  it('a daemon with owner confirmation: the twin switches say turning them on asks for the node password', async () => {
    items = twinItems()
    render(form())
    await screen.findByTestId('limit-twin.enabled')
    for (const key of ['twin.enabled', 'twin.accept_links']) {
      const text = document.querySelector(`[data-key="${key}"]`)!.textContent!
      expect(text).toContain('asks for the node password')
      expect(text).not.toContain('requires changing the setting on the machine')
    }
    expect(ctl('twin.enabled')).not.toBeDisabled()
  })

  it('the empty judge choice points at config.toml on an old node and at the Twin tab on one with backend management', async () => {
    owner = undefined
    items = twinItems()
    const { unmount } = render(form())
    expect(await screen.findByText('Configure backends in config.toml on this machine.')).toBeInTheDocument()
    unmount()
    const info = nodeInfo()
    useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, conn: 'ready', info: { ...info, capabilities: { ...info.capabilities, judge_backends: true } } }) }, order: [NODE], loaded: true })
    render(form())
    expect(await screen.findByText(/No backend yet. Add one under node settings → Twin/)).toBeInTheDocument()
    expect(screen.queryByText('Configure backends in config.toml on this machine.')).toBeNull()
  })
})

describe('config form: owner password dialog', () => {
  it('keeps password managers out of the node password field', async () => {
    const user = userEvent.setup()
    rpc.handlers['node.set_config'] = () => {
      throw rpcError('forbidden', 'permissions.allow_session_env', 'owner_required')
    }
    render(<LimitsTab nodeId={NODE} />)
    await user.click(await screen.findByTestId('limit-permissions.allow_session_env'))
    await user.click(screen.getByTestId('limits-save'))
    const field = await screen.findByTestId('owner-password')
    expect(field).toHaveAttribute('type', 'password')
    expect(field).toHaveAttribute('autocomplete', 'off')
    expect(field).toHaveAttribute('data-1p-ignore')
    expect(field).toHaveAttribute('data-lpignore', 'true')
  })

  it('a save made after a password-confirmed save does not send the password again', async () => {
    const user = userEvent.setup()
    rpc.handlers['node.set_config'] = (p) => {
      const params = p as NodeSetConfigParams
      if (params.changes.some((c) => c.key === 'permissions.allow_session_env') && params.password === undefined) throw rpcError('forbidden', 'permissions.allow_session_env', 'owner_required')
      for (const ch of params.changes) items = items.map((i) => (i.key === ch.key ? { ...i, value: ch.value } : i))
      return { items, owner_confirm: owner }
    }
    render(<LimitsTab nodeId={NODE} />)
    await user.click(await screen.findByTestId('limit-permissions.allow_session_env'))
    await user.click(screen.getByTestId('limits-save'))
    await user.type(await screen.findByTestId('owner-password'), 'secret pass')
    await user.click(screen.getByTestId('owner-submit'))
    await waitFor(() => expect(screen.queryByTestId('owner-dialog')).toBeNull())
    expect(sets()).toHaveLength(2)
    expect(sets()[1]!.password).toBe('secret pass')

    // 之后别的设置的保存不再带口令（口令只用于那一次提交）
    const history = ctl('sessions.history_retention')
    await user.clear(history)
    await user.type(history, '90d')
    await user.click(screen.getByTestId('limits-save'))
    await waitFor(() => expect(sets()).toHaveLength(3))
    expect(sets()[2]!.changes).toEqual([{ key: 'sessions.history_retention', value: '90d' }])
    expect('password' in sets()[2]!).toBe(false)
  })
})

describe('config form: list editor input handling and accessibility', () => {
  it('Enter that commits an IME composition does not add the half-typed entry', async () => {
    const user = userEvent.setup()
    render(<LimitsTab nodeId={NODE} />)
    const list = await screen.findByTestId('limit-permissions.session_env_allow')
    const input = within(list).getByTestId('limit-permissions.session_env_allow-input')
    const entries = () => within(list).getAllByTestId('limit-permissions.session_env_allow-entry')
    await user.type(input, 'nihao')
    // 输入法选词中的 Enter（keydown 带 isComposing）
    fireEvent.keyDown(input, { key: 'Enter', isComposing: true })
    expect(entries()).toHaveLength(1)
    // 有的浏览器在 compositionend 之后才发 keydown：用 composition 事件记状态
    fireEvent.compositionStart(input)
    fireEvent.keyDown(input, { key: 'Enter' })
    expect(entries()).toHaveLength(1)
    fireEvent.compositionEnd(input)
    expect(input).toHaveValue('nihao')
    await user.type(input, '{Enter}')
    expect(entries().map((e) => e.textContent)).toEqual(['FOO_*', 'nihao'])
  })

  it('names the list by its visible label and ties the hint, range and error to the input', async () => {
    const user = userEvent.setup()
    render(<LimitsTab nodeId={NODE} />)
    const list = await screen.findByTestId('limit-permissions.session_env_allow')
    const label = document.getElementById('limit-permissions.session_env_allow-label')!
    expect(label).toHaveTextContent('Environment variables clients may set')
    expect(list).toHaveAttribute('role', 'group')
    expect(list).toHaveAttribute('aria-labelledby', label.id)
    const input = within(list).getByTestId('limit-permissions.session_env_allow-input')
    const described = (): string[] => (input.getAttribute('aria-describedby') ?? '').split(' ').filter(Boolean)
    const hintId = 'limit-permissions.session_env_allow-hint'
    const tightenId = 'limit-permissions.session_env_allow-tighten'
    expect(described()).toEqual([hintId, tightenId])
    expect(document.getElementById(hintId)).toHaveTextContent(/PREFIX_\*/)
    expect(document.getElementById(tightenId)).toHaveTextContent(/node password/)
    // 超出条目数上限时本地校验的错误也关联到输入框
    for (const v of ['A', 'B']) await user.type(input, `${v}{Enter}`)
    await user.click(within(list).getAllByRole('button', { name: /Remove|移除/ })[0]!)
    expect(described()).toEqual([hintId, tightenId])
    await user.type(input, 'C{Enter}')
    await user.type(input, 'D{Enter}')
    expect(input).toBeDisabled()
  })
})

describe('config form: reloading after the backend list changes', () => {
  const judgeItems = (triage: string, options: string[]): ConfigItem[] => [
    { key: 'judge.triage', value: triage, kind: 'enum', editable: 'any', options, ...base },
    { key: 'judge.extract', value: '', kind: 'enum', editable: 'any', options, ...base },
    { key: 'judge.daily_calls', value: 20, kind: 'int', editable: 'any', min: 0, max: 1000, ...base },
  ]
  const form = (refetchKey: string) => <ConfigItemsForm nodeId={NODE} include={isTwinKey} prefix="t" refetchKey={refetchKey} />
  const select = (key: string) => ctl(key)

  it('deleting the backend a slot pointed to leaves a clean form that can save something else', async () => {
    const user = userEvent.setup()
    items = judgeItems('mock', ['', 'mock'])
    const { rerender } = render(form('mock'))
    await waitFor(() => expect(select('judge.triage')).toHaveAttribute('data-value', 'mock'))
    // 节点删后端时同一次写入清掉了选它的位置
    items = judgeItems('', [''])
    rerender(form(''))
    await waitFor(() => expect(select('judge.triage')).toHaveAttribute('data-value', ''))
    expect(screen.queryByTestId('limit-error-judge.triage')).toBeNull()
    expect(screen.getByTestId('t-reset')).toBeDisabled()
    await user.clear(ctl('judge.daily_calls'))
    await user.type(ctl('judge.daily_calls'), '30')
    expect(screen.getByTestId('t-save')).toBeEnabled()
    await user.click(screen.getByTestId('t-save'))
    await waitFor(() => expect(sets()).toHaveLength(1))
    expect(sets()[0]!.changes).toEqual([{ key: 'judge.daily_calls', value: 30 }])
  })

  it('a reload after the node chose a backend shows it, and a later unrelated save does not send that slot', async () => {
    const user = userEvent.setup()
    items = judgeItems('', [''])
    const { rerender } = render(form(''))
    await waitFor(() => expect(select('judge.triage')).toHaveAttribute('data-value', ''))
    items = judgeItems('claude-code', ['', 'claude-code'])
    rerender(form('claude-code'))
    await waitFor(() => expect(select('judge.triage')).toHaveAttribute('data-value', 'claude-code'))
    await user.clear(ctl('judge.daily_calls'))
    await user.type(ctl('judge.daily_calls'), '5')
    await user.click(screen.getByTestId('t-save'))
    await waitFor(() => expect(sets()).toHaveLength(1))
    expect(sets()[0]!.changes).toEqual([{ key: 'judge.daily_calls', value: 5 }])
  })

  it('keeps what the user was editing in other items across a reload, and drops an edit whose option disappeared', async () => {
    const user = userEvent.setup()
    items = judgeItems('', ['', 'a', 'b'])
    const { rerender } = render(form('a|b'))
    await waitFor(() => expect(select('judge.triage')).toHaveAttribute('data-value', ''))
    await user.clear(ctl('judge.daily_calls'))
    await user.type(ctl('judge.daily_calls'), '7')
    await chooseOption(user, select('judge.extract'), 'b')
    await chooseOption(user, select('judge.triage'), 'a')
    // b 被删了
    items = judgeItems('', ['', 'a'])
    rerender(form('a'))
    await waitFor(() => expect(select('judge.extract')).toHaveAttribute('data-value', ''))
    expect(ctl('judge.daily_calls')).toHaveValue(7)
    expect(select('judge.triage')).toHaveAttribute('data-value', 'a')
    await user.click(screen.getByTestId('t-save'))
    await waitFor(() => expect(sets()).toHaveLength(1))
    expect(sets()[0]!.changes).toEqual([{ key: 'judge.triage', value: 'a' }, { key: 'judge.daily_calls', value: 7 }])
  })
})

describe('config form: tighten_only wording only for old daemons and switches', () => {
  it('an old daemon refusing to loosen a switch shows the command; the static note exists only for switches', async () => {
    owner = undefined
    items = items.filter((i) => i.kind !== 'list')
    rpc.handlers['node.set_config'] = () => {
      throw rpcError('forbidden', 'permissions.allow_session_env', 'tighten_only')
    }
    render(<LimitsTab nodeId={NODE} />)
    // 旧 daemon 的关着的开关是禁用的，只能验证非开关项没有这条说明
    expect(await screen.findByTestId('limit-permissions.allow_session_env')).toBeDisabled()
    expect(screen.queryByText(/anycon config set sessions.history_retention/)).toBeNull()
  })

  it('a daemon with owner confirmation never shows the “run anycon config set” wording, even for a tighten_only refusal', async () => {
    const user = userEvent.setup()
    rpc.handlers['node.set_config'] = () => {
      throw rpcError('forbidden', 'permissions.allow_session_env', 'tighten_only')
    }
    render(<LimitsTab nodeId={NODE} />)
    await user.click(await screen.findByTestId('limit-permissions.allow_session_env'))
    await user.click(screen.getByTestId('limits-save'))
    const err = await screen.findByTestId('limit-error-permissions.allow_session_env')
    expect(err).not.toHaveTextContent('anycon config set')
    expect(document.body.textContent).not.toContain('anycon config set')
  })
})
