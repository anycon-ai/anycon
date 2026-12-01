// `/pair`（手机扫 `anycon pair --qr` 的二维码也落在这里）：连接图跟着配对进度走，图走到「通道亮起」之后才进节点。
import { act, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { PairPhase } from '@/features/pairing/usePairing'
import { nodeEntry } from '@/test/factories'
import { mockRouter } from '@/test/routerMock'
import { useNodes } from '@/stores/nodes'

const h = vi.hoisted(() => ({ navigate: vi.fn(), onPhase: null as ((p: PairPhase) => void) | null, onPaired: null as ((id: string) => void) | null }))
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), h.navigate, {}))
vi.mock('@/features/pairing/useLinkCode', () => ({ useLinkCode: () => '' }))
vi.mock('@/components/PairForm', () => ({
  PairForm: ({ onPhase, onPaired }: { onPhase: (p: PairPhase) => void; onPaired: (id: string) => void }) => {
    h.onPhase = onPhase
    h.onPaired = onPaired
    return <div data-testid="pair-form" />
  },
}))

import { PairPage } from './PairPage'

const NODE = 'n'.repeat(32)

beforeEach(() => {
  vi.useFakeTimers()
  h.navigate.mockReset()
  useNodes.setState({ byId: {}, order: [], loaded: true })
})

afterEach(() => {
  vi.useRealTimers()
})

describe('PairPage', () => {
  it('opens the new node only after the diagram has caught up and shown the channel', () => {
    render(<PairPage />)
    expect(screen.getByTestId('connection-diagram')).toHaveAttribute('data-view', 'idle')
    act(() => {
      useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE }) }, order: [NODE], loaded: true })
      h.onPhase?.('done')
      h.onPaired?.(NODE)
    })
    // 配对一下子就完成了，图还在一步步追
    expect(h.navigate).not.toHaveBeenCalled()
    for (let i = 0; i < 10 && screen.getByTestId('connection-diagram').getAttribute('data-view') !== 'done'; i++) act(() => void vi.advanceTimersToNextTimer())
    expect(screen.getByTestId('connection-diagram')).toHaveAttribute('data-view', 'done')
    expect(h.navigate).not.toHaveBeenCalled()
    act(() => void vi.advanceTimersByTime(1000))
    expect(h.navigate).toHaveBeenCalledWith({ to: '/n/$node', params: { node: 'nnnnnnnn' } })
  })
})
