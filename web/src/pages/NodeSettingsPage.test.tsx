// 节点设置的标签由 URL 的 `?tab=` 决定：安全提醒 / 接入请求的推送点进来直达「接入」（ADR-36）。
import { QueryClient, QueryClientProvider } from '@tanstack/react-query'
import { render, screen, within } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { enrollInfo, nodeEntry, nodeInfo } from '@/test/factories'
import { PREVIEW_TEMPLATE, previewNodeInfo } from '@/test/preview'
import { MIRROR_DEVICE, mirrorInfo } from '@/test/fakeMirrorDaemon'
import { FakeRpc } from '@/test/fakeRpc'
import { mockRouter } from '@/test/routerMock'
import { resetViewport, setViewport } from '@/test/viewport'
import { setRpc } from '@/transport/instance'
import { useEnroll } from '@/stores/enroll'
import { useNodes } from '@/stores/nodes'

const h = vi.hoisted(() => ({ navigate: vi.fn(), template: null as string | null }))
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), h.navigate, { node: 'nnnnnnnn' }))
// 「预览」标签取决于 hub 的 /api/config（react-query）；测试里直接给模板（null = hub 没配预览）
vi.mock('@/features/preview/availability', async (orig) => ({ ...(await orig<object>()), usePreviewTemplate: () => h.template }))

import { Route } from '@/routes/_app/_shell/n.$node.settings'
import { parseSettingsTab } from '@/lib/settingsTabs'
import { NodeSettingsPage } from './NodeSettingsPage'

const NODE = 'n'.repeat(32)
let rpc: FakeRpc

beforeEach(() => {
  h.navigate.mockReset()
  h.template = null
  rpc = new FakeRpc()
  rpc.handlers['node.enroll_status'] = () => ({ approval: true, password: { set: false, state: 'enabled', failures: 0 } })
  rpc.handlers['node.enroll_list'] = () => ({ enrolls: [] })
  rpc.handlers['node.audit'] = () => ({ entries: [] })
  rpc.handlers['node.devices'] = () => ({ devices: [] })
  setRpc(rpc)
  useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, name: 'mac-mini' }) }, order: [NODE], loaded: true })
  useEnroll.setState({ items: {}, resolved: {}, dialog: null, scannerOpen: false, securityTick: {} })
})
afterEach(() => setRpc(null))

describe('the About tab', () => {
  function mountAbout() {
    return render(
      <QueryClientProvider client={new QueryClient()}>
        <NodeSettingsPage tab="about" />
      </QueryClientProvider>,
    )
  }

  it('shows machine OS details and the daemon architecture when it differs', () => {
    useNodes.getState().patch(NODE, {
      conn: 'peer_offline',
      info: nodeInfo({
        platform: 'windows-x86_64',
        os: { name: 'Windows 11 Pro', version: '11 (26300)', arch: 'aarch64', daemon_arch: 'x86_64' },
      }),
    })
    mountAbout()
    const about = screen.getByTestId('node-about')
    expect(about).toHaveTextContent('Windows 11 Pro · 11 (26300) · aarch64')
    expect(about).toHaveTextContent('The daemon uses the x86_64 build.')
    expect(about).not.toHaveTextContent('windows-x86_64')
  })

  it('shows the platform for an older node', () => {
    useNodes.getState().patch(NODE, { conn: 'peer_offline', info: nodeInfo({ platform: 'linux-x86_64' }) })
    mountAbout()
    expect(screen.getByTestId('node-about')).toHaveTextContent('linux-x86_64')
    expect(screen.queryByText(/The daemon uses/)).toBeNull()
  })
})

describe('the Preview tab', () => {
  // 各节是左边导航里的链接（设置外壳），不再是 tablist
  const tabs = (): Array<string | null> => within(screen.getByTestId('node-settings-nav')).getAllByRole('link').map((t) => t.getAttribute('data-testid'))
  const withPreviewNode = (): void => useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, name: 'mac-mini', info: previewNodeInfo() }) }, order: [NODE], loaded: true })

  it('is there, between Limits and About, when the hub has preview configured and the node supports it', () => {
    h.template = PREVIEW_TEMPLATE
    withPreviewNode()
    render(<NodeSettingsPage />)
    expect(tabs()).toEqual(['tab-agent', 'tab-devices', 'tab-enroll', 'tab-workspace', 'tab-limits', 'tab-preview', 'tab-about'])
  })

  it('is not there when the hub has no preview, or the node does not support it', () => {
    withPreviewNode()
    const a = render(<NodeSettingsPage />)
    expect(tabs()).not.toContain('tab-preview')
    a.unmount()
    h.template = PREVIEW_TEMPLATE
    useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, name: 'mac-mini' }) }, order: [NODE], loaded: true })
    render(<NodeSettingsPage />)
    expect(tabs()).not.toContain('tab-preview')
  })

  it('?tab=preview opens it; without the tab it falls back to the first one', async () => {
    rpc.handlers['preview.list'] = () => ({ previews: [] })
    h.template = PREVIEW_TEMPLATE
    withPreviewNode()
    const a = render(<NodeSettingsPage tab="preview" />)
    expect(screen.getByTestId('tab-preview')).toHaveAttribute('aria-current', 'page')
    expect(await screen.findByTestId('preview-tab')).toBeInTheDocument()
    a.unmount()
    h.template = null
    render(<NodeSettingsPage tab="preview" />)
    expect(screen.getByTestId('tab-agent')).toHaveAttribute('aria-current', 'page')
    expect(screen.queryByTestId('preview-tab')).toBeNull()
  })

  it('picking it puts it in the URL', async () => {
    rpc.handlers['preview.list'] = () => ({ previews: [] })
    h.template = PREVIEW_TEMPLATE
    withPreviewNode()
    render(<NodeSettingsPage />)
    expect(screen.getByTestId('tab-preview')).toHaveAttribute('href', '/n/nnnnnnnn/settings?tab=preview')
  })
})

describe('?tab=', () => {
  it('has an "Access" tab between Devices and Workspace', () => {
    render(<NodeSettingsPage tab="enroll" />)
    const tabs = within(screen.getByTestId('node-settings-nav')).getAllByRole('link').map((t) => t.getAttribute('data-testid'))
    expect(tabs).toEqual(['tab-agent', 'tab-devices', 'tab-enroll', 'tab-workspace', 'tab-limits', 'tab-about'])
    expect(screen.getByTestId('tab-enroll')).toHaveAttribute('aria-current', 'page')
    expect(screen.getByTestId('enroll-tab')).toBeInTheDocument()
  })

  it('opens the first tab by default', () => {
    render(<NodeSettingsPage />)
    expect(screen.getByTestId('tab-agent')).toHaveAttribute('aria-current', 'page')
    expect(screen.queryByTestId('enroll-tab')).toBeNull()
  })

  it('picking a tab puts it in the URL (so a reload or a shared link lands there)', async () => {
    render(<NodeSettingsPage />)
    expect(screen.getByTestId('tab-enroll')).toHaveAttribute('href', '/n/nnnnnnnn/settings?tab=enroll')
  })

  it('a push with review=1 pops the approval dialog for the waiting request', async () => {
    rpc.handlers['node.enroll_list'] = () => ({ enrolls: [enrollInfo({ enroll_id: 'a' })] })
    render(<NodeSettingsPage tab="enroll" review />)
    await vi.waitFor(() => expect(useEnroll.getState().dialog).toEqual({ nodeId: NODE, enrollId: 'a' }))
  })

  it('?tab=limits opens the editable limits form for this node', async () => {
    rpc.handlers['node.get_config'] = () => ({ items: [{ key: 'sessions.max_concurrent', value: 3, kind: 'int', editable: 'any', env_override: false, min: 1, max: 32 }] })
    render(<NodeSettingsPage tab="limits" />)
    expect(screen.getByTestId('tab-limits')).toHaveAttribute('aria-current', 'page')
    expect(await screen.findByTestId('limit-sessions.max_concurrent')).toHaveValue(3)
    expect(rpc.calls.find((c) => c.method === 'node.get_config')!.nodeId).toBe(NODE)
  })

  it('only knows the real tabs', () => {
    expect(parseSettingsTab('enroll')).toBe('enroll')
    expect(parseSettingsTab('devices')).toBe('devices')
    expect(parseSettingsTab('preview')).toBe('preview')
    expect(parseSettingsTab('nope')).toBeUndefined()
    expect(parseSettingsTab(3)).toBeUndefined()
  })

  it('the route reads ?tab= and ?review=1 from the URL', () => {
    const validate = Route.options.validateSearch as (s: Record<string, unknown>) => { tab?: string; review?: boolean }
    expect(validate({ tab: 'enroll', review: 1 })).toEqual({ tab: 'enroll', review: true })
    expect(validate({ tab: 'enroll', review: '1' })).toEqual({ tab: 'enroll', review: true })
    expect(validate({ tab: 'bogus' })).toEqual({ tab: undefined, review: undefined })
    expect(validate({})).toEqual({ tab: undefined, review: undefined })
  })
})

describe('the Mirror tab', () => {
  it('shows connections only when this node can use agents from other nodes', async () => {
    const old = render(<NodeSettingsPage tab="mirror" />)
    expect(screen.queryByTestId('tab-mirror')).toBeNull()
    expect(screen.getByTestId('tab-agent')).toHaveAttribute('aria-current', 'page')
    old.unmount()
    useNodes.getState().patch(NODE, { info: mirrorInfo() })
    rpc.handlers['mirror.links'] = () => ({ links: [] })
    render(<NodeSettingsPage tab="mirror" />)
    expect(screen.getByTestId('tab-mirror')).toHaveAttribute('aria-current', 'page')
    expect(await screen.findByText(/No mirror connections yet/)).toBeInTheDocument()
  })

  it('reads the mirror device id only on the Devices tab', () => {
    const validate = Route.options.validateSearch as (s: Record<string, unknown>) => { tab?: string; mirrorDevice?: string }
    expect(validate({ tab: 'devices', mirrorDevice: MIRROR_DEVICE })).toMatchObject({ tab: 'devices', mirrorDevice: MIRROR_DEVICE })
    expect(validate({ tab: 'mirror', mirrorDevice: MIRROR_DEVICE }).mirrorDevice).toBeUndefined()
  })
})

// 设置外壳（web/DESIGN.md「设置外壳」）：手机上没有 `?tab=` 时是列表页，点进一节；有 `?tab=` 时直接是那一节，顶栏的返回回到列表页
describe('on phones', () => {
  beforeEach(() => setViewport('phone', { hover: false }))
  afterEach(() => resetViewport())

  it('without ?tab= it is the list of sections, linking to each one', () => {
    render(<NodeSettingsPage />)
    const nav = screen.getByTestId('node-settings-nav')
    expect(within(nav).getAllByRole('link').map((l) => l.getAttribute('data-testid'))).toEqual(['tab-agent', 'tab-devices', 'tab-enroll', 'tab-workspace', 'tab-limits', 'tab-about'])
    expect(screen.getByTestId('tab-devices')).toHaveAttribute('href', '/n/nnnnnnnn/settings?tab=devices')
    expect(screen.queryByTestId('node-settings-agent')).toBeNull()
  })

  it('?tab= opens that section with its title; back returns to the list', () => {
    render(<NodeSettingsPage tab="enroll" />)
    expect(screen.queryByTestId('node-settings-nav')).toBeNull()
    expect(screen.getByRole('heading', { level: 1, name: 'Access' })).toBeInTheDocument()
    screen.getByTestId('header-back').click()
    expect(h.navigate).toHaveBeenCalledWith({ to: '/n/$node/settings', params: { node: 'nnnnnnnn' }, search: { tab: undefined }, replace: false })
  })
})
