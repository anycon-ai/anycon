// 「网页有新版本了」横幅：点了刷新之后要看得出在进行，慢的时候说明在等什么。
import { render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, describe, expect, it, vi } from 'vitest'
import '@/i18n'
import { useHub } from '@/stores/hub'
import { useUi } from '@/stores/ui'
import { StatusBanner } from './StatusBanner'

vi.mock('@tanstack/react-router', () => ({ useNavigate: () => vi.fn(), Link: () => null }))
vi.mock('@/features/push/usePrompt', () => ({ useNotificationsPrompt: () => false, dismissNotificationsPrompt: vi.fn() }))

const hubBefore = useHub.getState()
afterEach(() => {
  useUi.setState({ updateReady: false, applyUpdate: null, updatePhase: 'ready' })
  useHub.setState(hubBefore)
})

describe('StatusBanner: a new version is ready', () => {
  it('shows progress after the click, ignores further clicks, and explains a slow switch', async () => {
    const apply = vi.fn(() => useUi.getState().setUpdatePhase('applying'))
    useUi.getState().setUpdateReady(apply)
    const { rerender } = render(<StatusBanner nodeId={null} nodeConn={null} />)
    const button = screen.getByRole('button', { name: 'Refresh' })
    await userEvent.click(button)
    expect(button).toHaveAttribute('aria-busy', 'true')
    await userEvent.click(button)
    expect(apply).toHaveBeenCalledTimes(1)
    expect(screen.getByText('A new version of the web app is ready.')).toBeInTheDocument()

    useUi.getState().setUpdatePhase('slow')
    rerender(<StatusBanner nodeId={null} nodeConn={null} />)
    expect(screen.getByText(/the browser is waiting for it/)).toBeInTheDocument()
  })

  it('the "version not supported" banner switches to the new version when one is ready: a plain reload would get the old page again', async () => {
    const apply = vi.fn()
    useUi.getState().setUpdateReady(apply)
    useHub.setState({ started: true, snapshot: { ...hubBefore.snapshot, halt: 'version' } })
    render(<StatusBanner nodeId={null} nodeConn={null} />)
    expect(screen.getByTestId('status-banner')).toHaveAttribute('data-kind', 'hub_version')
    await userEvent.click(screen.getByRole('button', { name: 'Reload' }))
    expect(apply).toHaveBeenCalledTimes(1)
  })
})
