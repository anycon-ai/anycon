// 镜像会话里「自动」模式被拒绝的说明：只在 autoUnavailable（镜像、会话在 auto、agent 的模式里已没有 auto）时给；
// 换了登录账号、agent 不肯续接时的说明和「用现在的账号继续」。
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import i18n from '@/i18n'
import type { ErrorBlock } from '../reducer'
import { ErrorView } from './Messages'

beforeEach(async () => {
  await i18n.changeLanguage('en')
})

const error = (over: Partial<ErrorBlock>): ErrorBlock => ({ key: 'e1', seq: 1, ts: 1, type: 'error', code: 'invalid_settings', message: 'invalid setting mode: unknown mode auto', recoverable: true, ...over })
const EXPLANATION = "Auto mode is not available for this agent right now: trust in its node's reviewer was turned off, or that node no longer offers a reviewer. Choose another permission mode and send again."

describe('ErrorView for a rejected Auto mode', () => {
  it('explains it on a mirrored session instead of showing the raw message', () => {
    render(<ErrorView block={error({})} autoUnavailable />)
    const block = screen.getByTestId('error-block')
    expect(block).toHaveTextContent(EXPLANATION)
    expect(block).not.toHaveTextContent('unknown mode auto')
  })

  it('is written in Chinese when the UI language is Chinese', async () => {
    await i18n.changeLanguage('zh')
    render(<ErrorView block={error({})} autoUnavailable />)
    expect(screen.getByTestId('error-block')).toHaveTextContent('这个 agent 现在不能用「自动」模式：对它所在节点的审查器的信任被关掉了，或者那个节点不再提供审查器。换一个权限模式再发。')
  })

  it('shows the raw message when the flag is off', () => {
    render(<ErrorView block={error({})} />)
    expect(screen.getByTestId('error-block')).toHaveTextContent('invalid setting mode: unknown mode auto')
    expect(screen.getByTestId('error-block')).not.toHaveTextContent('Auto mode is not available')
  })

  it('does not appear for another error code', () => {
    render(<ErrorView block={error({ code: 'agent_error' })} autoUnavailable />)
    expect(screen.getByTestId('error-block')).not.toHaveTextContent('Auto mode is not available')
  })
})

describe('ErrorView for a conversation from another account', () => {
  const refused = error({ code: 'account_switch_required', message: 'To continue on the current sign-in, add --allow-account-switch' })

  it('says what continuing shares, and offers it next to Retry', async () => {
    const onRetry = vi.fn()
    const onAllow = vi.fn()
    render(<ErrorView block={refused} onRetry={onRetry} onAllowAccountSwitch={onAllow} />)
    expect(screen.getByTestId('error-explained')).toHaveTextContent('the whole conversation, including files Claude has read, is shared with it')
    await userEvent.click(screen.getByRole('button', { name: 'Use this account' }))
    expect(onAllow).toHaveBeenCalledTimes(1)
    expect(onRetry).not.toHaveBeenCalled()
    await userEvent.click(screen.getByRole('button', { name: 'Retry' }))
    expect(onRetry).toHaveBeenCalledTimes(1)
    expect(onAllow).toHaveBeenCalledTimes(1)
  })

  it('has no such button for other errors, or where the turn cannot be retried', () => {
    const { rerender } = render(<ErrorView block={error({ code: 'agent_exited' })} onRetry={() => {}} onAllowAccountSwitch={() => {}} />)
    expect(screen.queryByTestId('error-allow-account')).toBeNull()
    rerender(<ErrorView block={refused} onAllowAccountSwitch={() => {}} />)
    expect(screen.queryByTestId('error-allow-account')).toBeNull()
  })
})
