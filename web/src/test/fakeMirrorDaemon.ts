import type { AgentInfo, MirrorLink, MirrorLinkParams, MirrorLinkSetParams, MirrorScopeGetParams, MirrorScopeGetResult, MirrorScopeSetParams, MirrorStatus, MirrorUnlinkParams, NodeInfo, PeerDevice } from '@/protocol'
import { mockAgent, nodeInfo } from './factories'
import { type FakeRpc, rpcError } from './fakeRpc'

export const MIRROR_HOST = 'a'.repeat(32)
export const MIRROR_PROJECT = 'b'.repeat(32)
export const MIRROR_DEVICE = 'd'.repeat(32)
export const MIRROR_CODE = 'QZXW-7391-MNBV-4826'

export const mirrorInfo = (over: Partial<NodeInfo> = {}): NodeInfo => ({
  ...nodeInfo(),
  capabilities: { ...nodeInfo().capabilities, mirror_source: true, mirror_target: true },
  mirror_source: true,
  mirror_target: true,
  ...over,
})

export const mirrorStatus = (over: Partial<MirrorStatus> = {}): MirrorStatus => ({
  name: 'Builder',
  enabled: true,
  paused: false,
  agents: [],
  remaining_runs: 1,
  remaining_turns: 20,
  ...over,
})

export const mirrorLink = (over: Partial<MirrorLink> = {}): MirrorLink => ({
  node_id: MIRROR_HOST,
  device_id: MIRROR_DEVICE,
  name: 'Builder',
  fingerprint: 'ff',
  paired_ms: 1,
  online: true,
  status: mirrorStatus(),
  ...over,
})

export const mirrorDevice = (over: Partial<PeerDevice> = {}): PeerDevice => ({
  device_id: MIRROR_DEVICE,
  kind: 'mirror',
  name: 'Project node',
  fingerprint: 'aa',
  online: true,
  paired_at_ms: 1,
  ...over,
})

export const mirroredAgent = (over: Partial<AgentInfo> = {}): AgentInfo => mockAgent({
  id: `codex@${MIRROR_HOST}`,
  label: 'Codex · Builder',
  driver: 'mirror',
  host: { node_id: MIRROR_HOST, name: 'Builder' },
  capabilities: { ...mockAgent().capabilities!, attachments: [] },
  modes: [
    { id: 'default', label: 'Default', default: true, risk: 'normal' },
    { id: 'accept_edits', label: 'Accept edits', risk: 'normal' },
    { id: 'bypass', label: 'Bypass', risk: 'dangerous' },
  ],
  options: [],
  ...over,
})

export class FakeMirrorDaemon {
  links: MirrorLink[] = []
  devices: PeerDevice[] = [mirrorDevice()]
  agents: AgentInfo[] = []
  scope: MirrorScopeGetResult = { scope: { paused: false, agents: [], models: [], max_runs: 1, daily_turns: 20 }, used_turns: 3 }
  code = MIRROR_CODE
  codeError: Error | null = null
  linkError: Error | null = null
  password: string | null = null
  /** `mirror.link_set` 要抛的错（`target_off` 之类）。 */
  trustError: Error | null = null

  constructor(rpc: FakeRpc) {
    rpc.handlers['mirror.links'] = () => ({ links: this.links })
    rpc.handlers['node.mirror_link_code'] = () => {
      if (this.codeError) throw this.codeError
      return { code: this.code, expires_ms: Date.now() + 600000 }
    }
    rpc.handlers['mirror.link'] = (raw) => {
      const params = raw as MirrorLinkParams
      if (this.linkError) throw this.linkError
      if (this.password && !params.confirm) throw rpcError('forbidden', 'confirm', 'owner_required')
      if (this.password && params.confirm !== this.password) throw rpcError('forbidden', 'confirm', 'owner_wrong_password')
      const link = mirrorLink({ node_id: params.node_id })
      this.links = [...this.links, link]
      return link
    }
    rpc.handlers['mirror.link_set'] = (raw) => {
      const params = raw as MirrorLinkSetParams
      const index = this.links.findIndex((link) => link.node_id === params.node_id)
      if (index < 0) throw rpcError('not_found')
      if (params.trust_reviewer) {
        if (this.trustError) throw this.trustError
        if (this.password && !params.confirm) throw rpcError('forbidden', 'confirm', 'owner_required')
        if (this.password && params.confirm !== this.password) throw rpcError('forbidden', 'confirm', 'owner_wrong_password')
      }
      const link: MirrorLink = { ...this.links[index]! }
      if (params.trust_reviewer) link.trust_reviewer = true
      else delete link.trust_reviewer
      this.links = this.links.map((item, i) => (i === index ? link : item))
      return link
    }
    rpc.handlers['mirror.unlink'] = (raw) => {
      this.links = this.links.filter((link) => link.node_id !== (raw as MirrorUnlinkParams).node_id)
      return {}
    }
    rpc.handlers['node.devices'] = () => ({ devices: this.devices })
    rpc.handlers['node.revoke_device'] = () => ({})
    rpc.handlers['agent.list'] = () => ({ agents: this.agents, etag: 'agents' })
    rpc.handlers['mirror.scope_get'] = (raw) => {
      if ((raw as MirrorScopeGetParams).requester !== MIRROR_DEVICE) throw rpcError('not_found')
      return this.scope
    }
    rpc.handlers['mirror.scope_set'] = (raw) => {
      const { requester, paused, agents, models, max_runs, daily_turns } = raw as MirrorScopeSetParams
      if (requester !== MIRROR_DEVICE) throw rpcError('not_found')
      const scope = this.scope.scope
      return {
        paused: paused ?? scope.paused,
        agents: agents ?? scope.agents,
        models: models ?? scope.models,
        max_runs: max_runs ?? scope.max_runs,
        daily_turns: daily_turns ?? scope.daily_turns,
      }
    }
  }
}
