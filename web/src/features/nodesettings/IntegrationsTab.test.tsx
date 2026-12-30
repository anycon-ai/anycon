import { render, screen, within } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import type { IntegrationStatus } from '@/protocol'
import { useNodes } from '@/stores/nodes'
import { nodeEntry, nodeInfo } from '@/test/factories'
import { FakeRpc, rpcError } from '@/test/fakeRpc'
import { setRpc } from '@/transport/instance'
import { IntegrationsTab } from './IntegrationsTab'

const NODE = 'test-node'
let rpc: FakeRpc

function node(supportsIntegrations: boolean) {
  const info = nodeInfo()
  info.capabilities.integrations = supportsIntegrations
  useNodes.setState({
    byId: { [NODE]: nodeEntry({ id: NODE, info, conn: 'ready' }) },
    order: [NODE],
    loaded: true,
  })
}

beforeEach(() => {
  rpc = new FakeRpc()
  setRpc(rpc)
  node(true)
})

afterEach(() => setRpc(null))

describe('node settings integrations', () => {
  it('does not request integration data on older nodes', () => {
    node(false)
    const { container } = render(<IntegrationsTab nodeId={NODE} />)
    expect(container).toBeEmptyDOMElement()
    expect(rpc.methods()).not.toContain('integration.status')
  })

  it('offers no operations to a device denied access to integration status', async () => {
    rpc.handlers['integration.status'] = () => { throw rpcError('forbidden') }
    render(<IntegrationsTab nodeId={NODE} />)
    expect(await screen.findByText('Integration status is unavailable for this device.')).toBeInTheDocument()
    expect(screen.queryByRole('button')).toBeNull()
  })

  it('shows who can read hosted webhooks, actual retention, credentials and queue status', async () => {
    let checked = Date.now()
    let outboundPaused = false
    let queueEmpty = false
    let authorizationPending = false
    rpc.handlers['integration.status'] = () => ({
      plugins: [],
      rules: [],
      deliveries: [],
      dropped_notices: 0,
      local_listener_configured: false,
      local_listener_ready: false,
      connections: [{
        id: 'connection',
        label: 'Team bot',
        plugin_id: 'telegram',
        capabilities: ['receive.http'],
        mode: 'hosted',
        condition: outboundPaused ? 'failed' : 'ready',
        enabled: true,
        outbound_paused: outboundPaused,
        hosted_draining: false,
        hosted_authorization_pending: authorizationPending,
        stale_hosted_events: 0,
        hosted: {
          operator: 'Test operator',
          origin: 'https://events.example.test',
          retention_ms: 48 * 3600 * 1000,
          max_events: 1000,
          max_bytes: 64 * 1024 * 1024,
          verifier: 'telegram.token.v1',
          notice_version: 1,
          credentials: ['secret_token'],
          confirmation: '',
        },
        hosted_status: {
          queued_events: queueEmpty ? 0 : 930,
          queued_bytes: queueEmpty ? 0 : 5120,
          expired_events: 3,
          rejected_events: 2,
          quarantined_events: 1,
          oldest_expiry_ms: queueEmpty ? null : Date.now() + 90 * 60_000,
        },
        hosted_status_at_ms: checked,
      }],
    }) satisfies IntegrationStatus
    render(<IntegrationsTab nodeId={NODE} />)
    expect(await screen.findByText(/Test operator operates https:\/\/events.example.test/)).toBeInTheDocument()
    const warning = within(screen.getByRole('note', { name: 'Hosted receiver access' }))
    expect(warning.getByText(/even while this node is online/)).toBeInTheDocument()
    expect(warning.getByText(/could be used to forge callbacks/)).toBeInTheDocument()
    expect(warning.getByText(/48 hours/)).toBeInTheDocument()
    expect(screen.getByText(/secret_token/)).toBeInTheDocument()
    expect(screen.getByText('930')).toBeInTheDocument()
    expect(screen.getByText('Plugin ready')).toBeInTheDocument()
    expect(screen.getByText(/can expire within two hours/)).toBeInTheDocument()
    expect(screen.getByText(/close to its queue limit/)).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /Pause connection/ })).toBeNull()
    checked -= 120_000
    const user = userEvent.setup()
    await user.click(screen.getByRole('button', { name: 'Refresh' }))
    expect(await screen.findByText(/Hosted receiver metrics may be out of date/)).toBeInTheDocument()
    expect(screen.queryByText(/close to its queue limit/)).toBeNull()
    outboundPaused = true
    await user.click(screen.getByRole('button', { name: 'Refresh' }))
    expect(await screen.findByText('Inbound reception remains enabled.')).toBeInTheDocument()
    expect(screen.getByText(/anycon integration resume connection/)).toBeInTheDocument()
    expect(screen.getByText(/anycon integration reception connection local/)).toBeInTheDocument()
    expect(screen.getByText(/Let the hosted queue drain/)).toBeInTheDocument()
    checked = Date.now()
    queueEmpty = true
    await user.click(screen.getByRole('button', { name: 'Refresh' }))
    expect(await screen.findByText('Queue is empty')).toBeInTheDocument()
    expect(screen.queryByText(/Hosted receiver metrics may be out of date/)).toBeNull()
    authorizationPending = true
    await user.click(screen.getByRole('button', { name: 'Refresh' }))
    expect(await screen.findByText(/Callbacks arriving before synchronization may be skipped/)).toBeInTheDocument()
  })

  it('shows live-only reception, the rule route, and expandable IDs for a former connection', async () => {
    const former = '12345678abcdefab12345678abcdefab'
    const delivery = 'abcd5678abcdefab12345678abcdefab'
    rpc.handlers['integration.status'] = () => ({
      plugins: [],
      dropped_notices: 0,
      local_listener_configured: false,
      local_listener_ready: false,
      connections: [
        { id: 'source', label: 'Code repository', plugin_id: 'github', mode: 'passthrough', capabilities: ['receive.http'], condition: 'ready', enabled: true, hosted_draining: false, stale_hosted_events: 0 },
        { id: 'destination', label: 'Team channel', plugin_id: 'telegram', mode: 'local', capabilities: ['send.text'], condition: 'ready', enabled: true, hosted_draining: false, stale_hosted_events: 0 },
      ],
      rules: [{ id: 'notify', source_connection_id: 'source', event: 'workflow_run.completed', filters: {}, action: 'send', target_connection_id: 'destination' }],
      deliveries: [{ id: delivery, connection_id: former, state: 'sent', attempts: 1, created_at_ms: 1_765_000_000_000 }],
    }) satisfies IntegrationStatus
    render(<IntegrationsTab nodeId={NODE} />)
    expect(await screen.findByText('No offline storage')).toBeInTheDocument()
    expect(screen.getByText(/Offline deliveries aren't queued/)).toBeInTheDocument()
    const rule = within(screen.getByText('workflow_run.completed').closest('li')!)
    expect(rule.getByText('Code repository')).toBeInTheDocument()
    expect(rule.getByText('To Team channel')).toBeInTheDocument()

    const receipt = screen.getByRole('button', { name: /Former connection 12345678.*abcd5678/ })
    expect(receipt).toHaveAttribute('aria-expanded', 'false')
    expect(screen.queryByText(delivery)).toBeNull()
    const user = userEvent.setup()
    await user.click(receipt)
    expect(screen.getByText(former)).toBeInTheDocument()
    expect(screen.getByText(delivery)).toBeInTheDocument()
  })
})
