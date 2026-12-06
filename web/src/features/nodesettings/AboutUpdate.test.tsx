// 节点设置「关于」里的「更新」一行（ADR-57）：节点的更新检查知道有更新的版本时才显示，链接只能是那个版本的 GitHub 发布页。
import { render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { RpcCallError } from '@/transport/rpcClient'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { NodeUpdateAvailable, NodeUpdateStatus } from '@/protocol'
import { nodeEntry, nodeInfo } from '@/test/factories'
import { mockRouter } from '@/test/routerMock'
import { useNodes } from '@/stores/nodes'
import { useUi } from '@/stores/ui'

const h = vi.hoisted(() => ({ navigate: vi.fn(), request: vi.fn() }))
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), h.navigate, { node: 'nnnnnnnn' }))
vi.mock('@/transport/instance', () => ({ getClient: () => ({}), rpc: () => ({ request: h.request }) }))

import { AboutTab } from './LimitsAndAbout'

const NODE = 'n'.repeat(32)

function mount(update?: NodeUpdateAvailable, status?: NodeUpdateStatus, online = false, platform = 'linux-x86_64', canCheck = false) {
  // 节点离线：不去取 node.stats，只看 node.info 里已有的内容
  useNodes.setState({
    byId: { [NODE]: nodeEntry({ id: NODE, conn: online ? 'ready' : 'peer_offline', info: nodeInfo({ version: '0.3.1', platform, update_available: update, update: status, capabilities: { ...nodeInfo().capabilities, update_check: canCheck } }) }) },
    order: [NODE],
    loaded: true,
  })
  return render(
    <QueryClientProvider client={new QueryClient()}>
      <AboutTab nodeId={NODE} />
    </QueryClientProvider>,
  )
}

const good: NodeUpdateAvailable = { latest: '0.4.0', url: 'https://github.com/anycon-ai/anycon/releases/tag/v0.4.0', checked_at_ms: 1 }
const idle: NodeUpdateStatus = { managed_by: 'installer', auto: false, remote: true, phase: 'idle' }

beforeEach(() => {
  h.navigate.mockReset()
  h.request.mockReset()
  h.request.mockImplementation(async (_nodeId: string, method: string) =>
    method === 'node.update'
      ? { ...idle, phase: 'waiting_for_idle', version: good.latest }
      : { uptime_ms: 0, db_bytes: 0, disk_free_bytes: 0 },
  )
})

describe('about: update notice', () => {
  it('shows the newer version and links to its release page', () => {
    mount(good)
    expect(screen.getByTestId('node-update')).toHaveTextContent('v0.4.0 is available.')
    const link = screen.getByTestId('node-update-link')
    expect(link).toHaveAttribute('href', 'https://github.com/anycon-ai/anycon/releases/tag/v0.4.0')
    expect(link).toHaveAttribute('target', '_blank')
    expect(link).toHaveAttribute('rel', 'noopener noreferrer')
  })

  it('shows nothing when the node knows of no newer version', () => {
    mount(undefined)
    expect(screen.queryByTestId('node-update')).toBeNull()
    // 以前的占位按钮「检查更新」不再有
    expect(screen.queryByText('Check for updates')).toBeNull()
  })

  it('ignores a notice whose version or link is not what the daemon would build', () => {
    for (const bad of [
      { ...good, url: 'https://evil.example/releases/tag/v0.4.0' },
      { ...good, url: 'https://github.com/anycon-ai/anycon/releases/tag/v0.5.0' },
      { ...good, latest: '0.4.0 <b>now</b>', url: 'https://github.com/anycon-ai/anycon/releases/tag/v0.4.0 <b>now</b>' },
      { ...good, latest: 'v0.4.0', url: 'https://github.com/anycon-ai/anycon/releases/tag/vv0.4.0' },
    ]) {
      const { unmount } = mount(bad)
      expect(screen.queryByTestId('node-update')).toBeNull()
      unmount()
    }
  })

  it('requests the known release and shows progress', async () => {
    mount(good, idle, true)
    await userEvent.click(screen.getByRole('button', { name: 'Update now' }))
    expect(h.request).toHaveBeenCalledWith(NODE, 'node.update', {})
    await waitFor(() => expect(screen.getByText('Waiting for active work to finish…')).toBeInTheDocument())
    expect(screen.getByRole('button', { name: 'Update now' })).toBeDisabled()
  })

  it('gives the command that turns automatic updates on or off', () => {
    const { unmount } = mount(good, idle, true)
    expect(screen.getByTestId('node-update-auto')).toHaveTextContent('Automatic updates are off. To turn them on, run this on the machine:')
    expect(screen.getByText('anycon config set update.auto true')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Copy command' })).toBeInTheDocument()
    unmount()
    mount(good, { ...idle, auto: true }, true)
    expect(screen.getByTestId('node-update-auto')).toHaveTextContent('Automatic updates are on. To turn them off, run this on the machine:')
    expect(screen.getByText('anycon config set update.auto false')).toBeInTheDocument()
  })

  it('gives the command that allows remote updates when they are off', () => {
    mount(good, { ...idle, remote: false }, true)
    expect(screen.getByTestId('node-update-remote-off')).toHaveTextContent('Remote updates are turned off on the machine.')
    expect(screen.getByText('anycon config set update.remote true')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Update now' })).toBeDisabled()
  })

  it('does not offer the automatic update switch for installations that cannot update themselves', () => {
    mount(good, { ...idle, managed_by: 'homebrew' }, true)
    expect(screen.queryByTestId('node-update-auto')).toBeNull()
    expect(screen.queryByText(/update\.auto/)).toBeNull()
  })

  it('shows the installation method and rollback reason', () => {
    mount(good, { ...idle, managed_by: 'homebrew', phase: 'rolled_back', version: good.latest, reason: 'health_timeout' })
    expect(screen.getByText('brew upgrade anycon')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Update now' })).toBeDisabled()
    expect(screen.getByText('Rolled back from v0.4.0.', { exact: false })).toBeInTheDocument()
    expect(screen.getByText('The new daemon did not become healthy before the deadline.')).toBeInTheDocument()
  })

  it('shows the macOS permission hint and blocks retry after a health timeout', () => {
    const last_rollback = { version: good.latest, reason: 'health_timeout' } as const
    mount(good, { ...idle, phase: 'rolled_back', version: good.latest, reason: last_rollback.reason, last_rollback }, true, 'macos-aarch64')
    expect(screen.getByText(/System Settings > Privacy & Security > Files and Folders/)).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Update now' })).toBeDisabled()
  })

  it('allows retry after an interrupted update', () => {
    const last_rollback = { version: good.latest, reason: 'interrupted' } as const
    mount(good, { ...idle, phase: 'rolled_back', version: good.latest, reason: last_rollback.reason, last_rollback }, true)
    expect(screen.getByRole('button', { name: 'Update now' })).toBeEnabled()
  })

  it('shows pending recovery separately from a completed rollback', () => {
    mount(good, { ...idle, phase: 'rolling_back', version: good.latest, reason: 'health_timeout' })
    expect(screen.getByText(/Waiting for the remaining daemon process to exit/)).toBeInTheDocument()
    expect(screen.getByText(/Run anycon doctor on the node/)).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Update now' })).toBeDisabled()
  })

  it('shows why an installation running as root cannot update', () => {
    mount(good, { ...idle, managed_by: 'root' }, true)
    expect(screen.getByText(/Self-update is unavailable as root/)).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Update now' })).toBeDisabled()
  })

  it.each(['unknown', 'future_value'])('falls back to generic update text for %s', (value) => {
    const update = { ...idle, managed_by: value, phase: value, reason: value } as NodeUpdateStatus
    mount(good, update, true)
    expect(screen.getByText('The installation type is unknown.')).toBeInTheDocument()
    expect(screen.getByText('Update status is unknown.')).toBeInTheDocument()
    expect(screen.getByText('Update reason is unknown.')).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Update now' })).toBeDisabled()
  })

  describe('check for updates', () => {
    it('is not offered by an old daemon', () => {
      mount(undefined, idle, true)
      expect(screen.queryByRole('button', { name: 'Check for updates' })).toBeNull()
      expect(screen.queryByTestId('node-update-last-check')).toBeNull()
    })

    it('checks now, stores the result and enables the install button', async () => {
      let resolve: (v: unknown) => void = () => {}
      h.request.mockImplementation((_n: string, method: string) =>
        method === 'node.update_check'
          ? new Promise((r) => (resolve = r))
          : Promise.resolve({ uptime_ms: 0, db_bytes: 0, disk_free_bytes: 0 }),
      )
      mount(undefined, idle, true, 'linux-x86_64', true)
      expect(screen.getByRole('button', { name: 'Update now' })).toBeDisabled()
      await userEvent.click(screen.getByRole('button', { name: 'Check for updates' }))
      expect(h.request).toHaveBeenCalledWith(NODE, 'node.update_check', {})
      expect(screen.getByRole('button', { name: 'Checking…' })).toBeDisabled()
      resolve({ update: { ...idle, last_check_ms: Date.now() }, update_available: good })
      await waitFor(() => expect(screen.getByTestId('node-update')).toHaveTextContent('v0.4.0 is available.'))
      expect(screen.getByTestId('node-update-last-check')).toHaveTextContent('Last checked')
      expect(screen.getByRole('button', { name: 'Update now' })).toBeEnabled()
      expect(screen.getByRole('button', { name: 'Check for updates' })).toBeEnabled()
    })

    it('shows the daemon reason when the check fails', async () => {
      h.request.mockRejectedValue(
        new RpcCallError('rpc', 'x', { code: -32000, message: 'x', data: { code: 'internal', reason: 'check_failed' } }),
      )
      mount(undefined, idle, true, 'linux-x86_64', true)
      await userEvent.click(screen.getByRole('button', { name: 'Check for updates' }))
      await waitFor(() => expect(screen.getByRole('button', { name: 'Check for updates' })).toBeEnabled())
      expect(useUi.getState().toasts.map((x) => x.text)).toContain('Could not check for a newer release.')
    })

    it('gives the command to turn the check on instead of a button when the node has it off', () => {
      mount(undefined, { ...idle, check_disabled: true }, true, 'linux-x86_64', true)
      expect(screen.queryByRole('button', { name: 'Check for updates' })).toBeNull()
      expect(screen.getByTestId('node-update-check-off')).toHaveTextContent('Update checks are turned off on this node.')
      expect(screen.getByText('anycon config set update.check true')).toBeInTheDocument()
    })
  })
})
