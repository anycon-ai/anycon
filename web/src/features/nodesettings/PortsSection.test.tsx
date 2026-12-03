// 节点设置 → 预览里的端口一段：允许的端口、其余在监听的端口、允许 / 移除、按端口号允许、探测不可用、没有能力时不显示。
import { render, screen, waitFor, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { PreviewPortsResult, PreviewSetPortAllowedParams } from '@/protocol'
import { nodeEntry } from '@/test/factories'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { PREVIEW_NODE, previewNodeInfo, previewPort } from '@/test/preview'
import { mockRouter } from '@/test/routerMock'
import { setRpc } from '@/transport/instance'
import { useNodes } from '@/stores/nodes'
import { useUi } from '@/stores/ui'
import { PreviewTab } from './PreviewTab'

const navigate = vi.hoisted(() => vi.fn())
vi.mock('@tanstack/react-router', async (orig) => mockRouter(await orig<object>(), navigate, { node: 'nnnnnnnn' }))

const NODE = PREVIEW_NODE
let rpc: FakeRpc
let result: PreviewPortsResult

function setNode(admin: boolean): void {
  const info = previewNodeInfo()
  useNodes.setState({ byId: { [NODE]: nodeEntry({ id: NODE, info: { ...info, capabilities: { ...info.capabilities, preview_ports_admin: admin } } }) }, order: [NODE], loaded: true })
}
const allowCalls = () => rpc.calls.filter((c) => c.method === 'preview.set_port_allowed').map((c) => c.params as PreviewSetPortAllowedParams)

beforeEach(() => {
  result = { detection: 'ok', ports: [previewPort(5173), previewPort(8080, { source: 'config', session_id: null, process: null })], blocked: [{ port: 9000, process: 'python3' }] }
  rpc = new FakeRpc()
  rpc.handlers['preview.list'] = () => ({ previews: [] })
  rpc.handlers['preview.ports'] = () => result
  rpc.handlers['preview.set_port_allowed'] = (p) => ({ allow_ports: [(p as PreviewSetPortAllowedParams).port] })
  setRpc(rpc)
  useUi.setState({ toasts: [] })
  setNode(true)
})
afterEach(() => setRpc(null))

describe('node settings: preview ports', () => {
  it('asks for the blocked ports too and lists allowed ports with their source and process', async () => {
    render(<PreviewTab nodeId={NODE} />)
    const rows = await screen.findAllByTestId('preview-port')
    expect(rows.map((r) => r.getAttribute('data-port'))).toEqual(['5173', '8080'])
    expect(within(rows[0]!).getByText('Started by a session')).toBeInTheDocument()
    expect(rows[0]!).toHaveTextContent('node')
    expect(within(rows[1]!).getByText('Allowed in settings')).toBeInTheDocument()
    expect(within(rows[0]!).queryByTestId('preview-port-remove')).toBeNull()
    expect(rpc.calls.find((c) => c.method === 'preview.ports')!.params).toEqual({ include_blocked: true })
    expect(screen.getByTestId('preview-policy')).toHaveTextContent(/127\.0\.0\.1 and ::1/)
    expect(screen.getByTestId('preview-policy')).not.toHaveTextContent('config.toml')
  })

  it('allows a blocked port, and removes a port that was allowed in settings', async () => {
    const user = userEvent.setup()
    render(<PreviewTab nodeId={NODE} />)
    const blocked = await screen.findByTestId('preview-blocked')
    expect(blocked).toHaveTextContent('python3')
    await user.click(within(blocked).getByTestId('preview-blocked-allow'))
    await waitFor(() => expect(allowCalls()).toEqual([{ port: 9000, allowed: true }]))
    await user.click(within(screen.getAllByTestId('preview-port')[1]!).getByTestId('preview-port-remove'))
    await waitFor(() => expect(allowCalls()[1]).toEqual({ port: 8080, allowed: false }))
  })

  it('allows a port by number, and checks the range before asking', async () => {
    const user = userEvent.setup()
    render(<PreviewTab nodeId={NODE} />)
    await screen.findAllByTestId('preview-port')
    await user.type(screen.getByTestId('preview-allow-number'), '70000')
    await user.click(screen.getByTestId('preview-allow-submit'))
    expect(screen.getByTestId('preview-allow-invalid')).toBeInTheDocument()
    expect(allowCalls()).toHaveLength(0)
    await user.clear(screen.getByTestId('preview-allow-number'))
    await user.type(screen.getByTestId('preview-allow-number'), '3000')
    await user.click(screen.getByTestId('preview-allow-submit'))
    await waitFor(() => expect(allowCalls()).toEqual([{ port: 3000, allowed: true }]))
    await waitFor(() => expect(screen.getByTestId('preview-allow-number')).toHaveValue(null))
  })

  it('explains the node’s own port cannot be previewed', async () => {
    const user = userEvent.setup()
    rpc.handlers['preview.set_port_allowed'] = () => {
      throw rpcError('invalid', 'port', 'hub_port')
    }
    render(<PreviewTab nodeId={NODE} />)
    await screen.findAllByTestId('preview-port')
    await user.type(screen.getByTestId('preview-allow-number'), '7000')
    await user.click(screen.getByTestId('preview-allow-submit'))
    await waitFor(() => expect(useUi.getState().toasts.some((x) => /node’s own port/.test(x.text))).toBe(true))
  })

  it('says only explicitly allowed ports work when detection is unavailable', async () => {
    result = { detection: 'unavailable', ports: [previewPort(8080, { source: 'config', session_id: null, process: null })], blocked: [] }
    render(<PreviewTab nodeId={NODE} />)
    expect(await screen.findByTestId('preview-ports-unavailable')).toHaveTextContent(/only ports allowed here/)
  })

  it('without the capability there is no port section and the old paragraph stays', async () => {
    setNode(false)
    render(<PreviewTab nodeId={NODE} />)
    await screen.findByTestId('preview-policy')
    expect(screen.queryByTestId('preview-ports')).toBeNull()
    expect(rpc.methods()).not.toContain('preview.ports')
    expect(screen.getByTestId('preview-policy')).toHaveTextContent('preview.allow_ports')
  })
})
