// 会话列表的行（web/DESIGN.md「会话列表行」）：两行字，第二行是 agent 图形 + 模型、项目、分支、摘要；行尾是状态和紧凑时间。
import { render, screen, within } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import i18n from '@/i18n'
import { mockAgent, nodeEntry, resetSeq, summary } from '@/test/factories'
import { mockRouter } from '@/test/routerMock'
import { useNodes } from '@/stores/nodes'
import type { SessionItem } from '@/stores/sessions'

const navigate = vi.hoisted(() => vi.fn())
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), navigate, { node: 'nnnnnnnn' }))

import { SessionList, SessionListItem } from './SessionListItem'

const NODE = 'n'.repeat(32)
const NOW = new Date(2026, 11, 16, 10, 0).getTime()
const item = (over: Parameters<typeof summary>[0]): SessionItem => ({ ...summary({ title: 'Fix the login bug', updated_at_ms: NOW - 3 * 3_600_000, ...over }), node_id: NODE, cached_seq: 0 })

beforeEach(async () => {
  resetSeq()
  vi.useFakeTimers({ toFake: ['Date'] })
  vi.setSystemTime(NOW)
  await i18n.changeLanguage('en')
  useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, agents: [mockAgent(), mockAgent({ id: 'codex', label: 'Codex' })] }) }, order: [NODE], loaded: true })
})
afterEach(() => vi.useRealTimers())

describe('session list rows', () => {
  it('second line: agent glyph and model (the agent id is not written out), project, branch, then the summary', () => {
    render(
      <SessionList>
        <SessionListItem showProject session={item({ id: 'a', agent: 'codex', settings: { model: 'gpt-6' }, project: 'app', worktree: { id: 'w1', branch: 'anycon/fix', base: 'main', base_sha: 'abc', path: '.anycon/worktrees/fix', state: 'active' }, preview: 'Refreshed the token' })} />
      </SessionList>,
    )
    const meta = screen.getByTestId('session-list-meta')
    expect(meta.querySelector('[data-agent-glyph="codex"]')).toHaveTextContent('Cx')
    expect(meta).toHaveTextContent('gpt-6')
    expect(within(meta).getByTestId('session-list-project')).toHaveTextContent('app')
    expect(within(meta).getByTestId('session-list-branch')).toHaveTextContent('anycon/fix')
    expect(within(meta).getByTestId('session-list-preview')).toHaveTextContent('—Refreshed the token')
    // id 不作为文字出现；显示名给读屏、放在悬停提示里
    expect(within(meta).queryByText('codex')).toBeNull()
    expect(within(meta).getByText('Codex')).toHaveClass('sr-only')
  })

  it('without a model the second line names the agent by its label', () => {
    render(<SessionListItem session={item({ id: 'a', agent: 'mock', settings: {} })} />)
    expect(screen.getByTestId('session-list-meta')).toHaveTextContent('Mock')
  })

  it('first line ends with the status and the compact time (full date in the tooltip); the row reads title, status, time', () => {
    render(<SessionListItem session={item({ id: 'a', status: 'running' })} />)
    const time = screen.getByTestId('session-list-time')
    expect(time).toHaveTextContent('3h')
    expect(time).toHaveAttribute('title', expect.stringContaining('2026'))
    const text = screen.getByTestId('session-list-item').textContent ?? ''
    expect(text.indexOf('Fix the login bug')).toBeLessThan(text.indexOf('Running'))
    expect(text.indexOf('Running')).toBeLessThan(text.indexOf('3 hr. ago'))
  })

  it('the leading shape is the only status shape in the row; the status on the right is words only, kept for screen readers on phones', () => {
    render(<SessionListItem session={item({ id: 'a', status: 'waiting_permission', pending_permissions: 2 })} />)
    const row = screen.getByTestId('session-list-item')
    expect(row.querySelectorAll('[data-shape]')).toHaveLength(1)
    const status = screen.getByTestId('session-list-status')
    expect(status).toHaveTextContent('Needs approval · 2')
    expect(status.querySelector('svg, [data-shape]')).toBeNull()
    expect(status).toHaveClass('max-sm:sr-only')
  })

  it('separators are elements of their own, so the gap is the same on both sides of each “·”', () => {
    render(<SessionListItem showProject session={item({ id: 'a', project: 'app', worktree: { id: 'w1', branch: 'anycon/fix', base: 'main', base_sha: 'abc', path: '.anycon/worktrees/fix', state: 'active' }, preview: 'Done' })} />)
    const meta = screen.getByTestId('session-list-meta')
    const seps = Array.from(meta.children).filter((c) => c.textContent === '·')
    expect(seps).toHaveLength(2)
    for (const sep of seps) expect(sep).toHaveAttribute('aria-hidden')
    expect(meta).toHaveClass('gap-1.5')
    expect(within(meta).getByTestId('session-list-branch')).toHaveClass('gap-1')
  })

  // jsdom 不排版：截断顺序由这几个 flex 属性决定（实际效果在窄屏截图里看）。摘要基准宽度 0、只占剩下的空间，最先没；
  // 分支名的收缩系数远大于项目名，接着让；agent 图形和模型名不收缩。
  it('when the second line does not fit: the summary goes first, then the branch, then the project; the glyph and model never shrink', () => {
    render(<SessionListItem showProject session={item({ id: 'a', settings: { model: 'gpt-6' }, project: 'app', worktree: { id: 'w1', branch: 'anycon/fix', base: 'main', base_sha: 'abc', path: '.anycon/worktrees/fix', state: 'active' }, preview: 'Done' })} />)
    const meta = screen.getByTestId('session-list-meta')
    expect(within(meta).getByTestId('session-list-preview')).toHaveClass('flex-1', 'basis-0', 'min-w-0')
    expect(within(meta).getByTestId('session-list-branch')).toHaveClass('shrink-[100000]')
    expect(within(meta).getByTestId('session-list-project')).toHaveClass('min-w-0', 'truncate')
    expect(within(meta).getByText('gpt-6').parentElement).toHaveClass('shrink-0')
  })

  it('a list is one bordered block with dividers; rows have no border of their own', () => {
    render(
      <SessionList testId="list">
        <SessionListItem session={item({ id: 'a' })} />
        <SessionListItem session={item({ id: 'b', title: 'Second' })} />
      </SessionList>,
    )
    const list = screen.getByTestId('list')
    expect(list.tagName).toBe('UL')
    expect(list).toHaveClass('divide-y', 'rounded-lg', 'border')
    for (const li of Array.from(list.children)) {
      expect(li.tagName).toBe('LI')
      expect(li).not.toHaveClass('border')
    }
  })
})
