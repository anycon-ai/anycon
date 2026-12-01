// 零节点首页（spec/web.md § 4.2.1）：先说结果，再是安装和输入短码两步；配对一开始就请外面留住这一页，问完口令和通知才进节点。
import { act, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { PairPhase } from '@/features/pairing/usePairing'
import { nodeEntry } from '@/test/factories'
import { mockRouter } from '@/test/routerMock'
import { useNodes } from '@/stores/nodes'

const h = vi.hoisted(() => ({ navigate: vi.fn(), onPhase: null as ((p: PairPhase) => void) | null, onPaired: null as ((id: string) => void) | null }))
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), h.navigate, {}))
vi.mock('@/components/PageHeader', () => ({ PageHeader: () => null }))
vi.mock('@/components/PairForm', () => ({
  PairForm: ({ onPhase, onPaired }: { onPhase: (p: PairPhase) => void; onPaired: (id: string) => void }) => {
    h.onPhase = onPhase
    h.onPaired = onPaired
    return <div data-testid="pair-form" />
  },
}))
vi.mock('@/features/setup/PasswordStep', () => ({
  PasswordStep: ({ onDone }: { onDone: () => void }) => <button type="button" onClick={onDone} data-testid="password-step-done" />,
}))
vi.mock('@/features/setup/NotificationsStep', () => ({
  NotificationsStep: ({ onDone }: { onDone: () => void }) => <button type="button" onClick={onDone} data-testid="notify-step-done" />,
}))

import { GetStarted } from './GetStarted'

const NODE = 'n'.repeat(32)

beforeEach(() => {
  h.navigate.mockReset()
  h.onPhase = null
  h.onPaired = null
  useNodes.setState({ byId: {}, order: [], loaded: true })
})

describe('GetStarted', () => {
  it('leads with the outcome, then the commands to paste and the code to enter', () => {
    render(<GetStarted onHold={() => {}} />)
    expect(screen.getByRole('heading', { level: 1 })).toHaveTextContent(/keep working when you leave your desk|agent 不停工/)
    expect(screen.getByTestId('setup-commands')).toHaveTextContent('anycon pair')
    expect(screen.getByTestId('pair-form')).toBeInTheDocument()
    expect(screen.getByText('anycon pair --qr')).toBeInTheDocument()
    expect(screen.getByTestId('connection-diagram')).toHaveAttribute('data-view', 'idle')
    expect(screen.getByTestId('security-explainer-open')).toBeInTheDocument()
  })

  it('holds the page from the moment pairing starts, and lets go again when it fails', () => {
    const onHold = vi.fn()
    render(<GetStarted onHold={onHold} />)
    expect(onHold).toHaveBeenLastCalledWith(false)
    act(() => h.onPhase?.('connecting'))
    expect(onHold).toHaveBeenLastCalledWith(true)
    act(() => h.onPhase?.('error'))
    expect(onHold).toHaveBeenLastCalledWith(false)
  })

  it('asks about a password and notifications for the new node, then opens it and releases the page', async () => {
    const user = userEvent.setup()
    const onHold = vi.fn()
    render(<GetStarted onHold={onHold} />)
    act(() => {
      h.onPhase?.('done')
      h.onPaired?.(NODE)
    })
    expect(screen.queryByTestId('setup-commands')).toBeNull()
    expect(onHold).toHaveBeenLastCalledWith(true)
    useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE }) }, order: [NODE], loaded: true })
    await user.click(screen.getByTestId('password-step-done'))
    expect(h.navigate).not.toHaveBeenCalled()
    await user.click(screen.getByTestId('notify-step-done'))
    expect(onHold).toHaveBeenLastCalledWith(false)
    expect(h.navigate).toHaveBeenCalledWith({ to: '/n/$node', params: { node: 'nnnnnnnn' } })
  })
})
