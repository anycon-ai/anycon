// `agent_input`（docs/spec/daemon.md § 31）：anycon 交给 agent 的文字在界面上读得到一字不差的原文。
import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it } from 'vitest'
import i18n from '@/i18n'
import type { AgentInputNote, UserBlock } from '../reducer'
import { AgentInputLine } from './AgentInput'
import { UserBubble } from './Messages'

beforeEach(async () => {
  await i18n.changeLanguage('en')
})

const note = (over: Partial<AgentInputNote>): AgentInputNote => ({ kind: 'attachments', text: '', truncated: false, seq: 7, ...over })

describe('AgentInputLine', () => {
  it('is one quiet line that opens to the exact text, whitespace and markup untouched', async () => {
    const user = userEvent.setup()
    const text = '[Attached files, saved in the working directory]\n- .anycon/attachments/s1/<b>report</b>.pdf (application/pdf, 3.0 KB)'
    render(<AgentInputLine note={note({ text })} />)
    const line = screen.getByTestId('agent-input')
    expect(line).toHaveAttribute('data-kind', 'attachments')
    expect(line).toHaveTextContent('anycon added the attachment paths after this message')
    expect(screen.queryByTestId('agent-input-text')).toBeNull()
    await user.click(within(line).getByRole('button', { expanded: false }))
    const shown = screen.getByTestId('agent-input-text')
    expect(shown.textContent).toBe(text)
    expect(shown.querySelector('b')).toBeNull()
    expect(line).toHaveTextContent('The exact text the agent received:')
    expect(screen.queryByTestId('agent-input-truncated')).toBeNull()
  })

  it('names each kind, and says how many messages were merged', () => {
    const cases: Array<[Partial<AgentInputNote>, string]> = [
      [{ kind: 'merged', messageCount: 3 }, 'These 3 messages went to the agent as one message'],
      [{ kind: 'merged' }, 'Several messages went to the agent as one message'],
      [{ kind: 'instructions_changed' }, 'anycon told the agent that the additional instructions changed'],
      [{ kind: 'mirror_instructions' }, 'Instructions anycon gave the mirrored agent'],
      [{ kind: 'mirror_tools' }, 'Workspace tools anycon gave the mirrored agent'],
      [{ kind: 'mirror_reviewer' }, "Note anycon gave the mirrored agent's command reviewer"],
      // 更新的 daemon 发来的、这个版本不认识的种类：通用的说明，原文照样能看
      [{ kind: 'something_new' as AgentInputNote['kind'] }, 'Text anycon added for the agent'],
    ]
    for (const [over, label] of cases) {
      const { unmount } = render(<AgentInputLine note={note(over)} />)
      expect(screen.getByTestId('agent-input')).toHaveTextContent(label)
      unmount()
    }
  })

  it('says so when the text was cut', async () => {
    const user = userEvent.setup()
    render(<AgentInputLine note={note({ kind: 'merged', messageCount: 2, text: 'first part…', truncated: true })} />)
    await user.click(screen.getByRole('button'))
    expect(screen.getByTestId('agent-input-truncated')).toHaveTextContent('too long to show in full')
  })

  it('is written in Chinese when the UI language is Chinese', async () => {
    await i18n.changeLanguage('zh')
    render(<AgentInputLine note={note({ kind: 'merged', messageCount: 2 })} />)
    expect(screen.getByTestId('agent-input')).toHaveTextContent('这 2 条消息合成一条发给了 agent')
  })
})

describe('UserBubble', () => {
  const block: UserBlock = { type: 'user', key: 'u1', seq: 1, ts: 1, messageId: 'm1', content: 'see these', byDevice: 'me', attachments: [] }

  it('lists what anycon added under the message, and nothing when it added nothing', async () => {
    const user = userEvent.setup()
    const { rerender } = render(<UserBubble block={block} />)
    expect(screen.queryByTestId('agent-input')).toBeNull()
    rerender(<UserBubble block={{ ...block, agentInputs: [note({ kind: 'merged', messageCount: 2, text: 'both', seq: 5 }), note({ text: 'files', seq: 6 })] }} />)
    const lines = screen.getAllByTestId('agent-input')
    expect(lines.map((l) => l.dataset.kind)).toEqual(['merged', 'attachments'])
    // 气泡里仍然只有用户自己写的字
    expect(screen.getByText('see these')).toBeInTheDocument()
    await user.click(within(lines[1]!).getByRole('button'))
    expect(screen.getByTestId('agent-input-text').textContent).toBe('files')
  })
})
