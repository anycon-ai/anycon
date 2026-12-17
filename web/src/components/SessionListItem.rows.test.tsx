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
    expect(meta).toHaveTextContent('· app')
    expect(within(meta).getByTestId('session-list-branch')).toHaveTextContent('anycon/fix')
    expect(within(meta).getByTestId('session-list-preview')).toHaveTextContent('— Refreshed the token')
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
