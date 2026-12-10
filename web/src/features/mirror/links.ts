import type { TFunction } from 'i18next'
import { create } from 'zustand'
import type { MirrorLink, MirrorLinkParams, MirrorLinksResult, MirrorUnlinkParams, NodeMirrorLinkCodeResult } from '@/protocol'
import { describeError } from '@/lib/errors'
import type { NodeEntry } from '@/stores/nodes'
import { rpc } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'
import { linkPairingErrorKey } from '@/features/twin/links'

export const useMirrorLinksTick = create<Record<string, number>>(() => ({}))

export function bumpMirrorLinks(nodeId: string): void {
  useMirrorLinksTick.setState((s) => ({ [nodeId]: (s[nodeId] ?? 0) + 1 }))
}

export async function listMirrorLinks(nodeId: string): Promise<MirrorLink[]> {
  return (await rpc().request<MirrorLinksResult>(nodeId, 'mirror.links', {})).links
}

export async function unlinkMirror(nodeId: string, peerId: string): Promise<void> {
  const params: MirrorUnlinkParams = { node_id: peerId }
  await rpc().request(nodeId, 'mirror.unlink', params)
}

// 短码只在添加对话框持有的提交函数里，供主人确认重试使用。
export async function prepareMirrorLink(nodeId: string, peerId: string): Promise<(confirm?: string) => Promise<MirrorLink>> {
  const { code } = await rpc().request<NodeMirrorLinkCodeResult>(peerId, 'node.mirror_link_code', {})
  return (confirm) => {
    const params: MirrorLinkParams = { code, node_id: peerId, ...(confirm === undefined ? {} : { confirm }) }
    return rpc().request<MirrorLink>(nodeId, 'mirror.link', params, 75_000)
  }
}

export type MirrorCandidateBlock = 'linked' | 'offline' | 'unsupported' | 'sourceOff'

export function mirrorCandidateBlock(node: NodeEntry, links: readonly MirrorLink[]): MirrorCandidateBlock | null {
  if (links.some((link) => link.node_id === node.id)) return 'linked'
  if (node.conn !== 'ready') return 'offline'
  if (node.info?.capabilities.mirror_source !== true) return 'unsupported'
  if (node.info.mirror_source !== true) return 'sourceOff'
  return null
}

export const MIRROR_LINK_ERRORS = {
  timeout: 'mirror.errors.notAccepted',
  forbidden: 'mirror.errors.forbidden',
  no_hub: 'mirror.errors.noHub',
  offline: 'errors.nodeOffline',
  hub_changed: 'mirror.errors.hubChanged',
  hub_unsupported: 'mirror.errors.hubUnsupported',
  target_off: 'mirror.targetOff',
  source_off: 'mirror.blocked.sourceOff',
  not_paired: 'mirror.errors.notPaired',
} as const

function isMirrorLinkReason(reason: string): reason is keyof typeof MIRROR_LINK_ERRORS {
  return Object.hasOwn(MIRROR_LINK_ERRORS, reason)
}

export function describeMirrorLinkError(error: unknown, t: TFunction, step: 'code' | 'link'): string {
  if (!(error instanceof RpcCallError)) return t(step === 'code' ? 'mirror.errors.codeStep' : 'mirror.errors.linkStep')
  if (error.kind === 'rpc') {
    const shared = linkPairingErrorKey(error)
    if (shared) return t(shared)
    if (error.reason && isMirrorLinkReason(error.reason)) return t(MIRROR_LINK_ERRORS[error.reason])
    if (error.code === 'unsupported' && step === 'code' && !error.reason) return t('mirror.errors.codeNoHub')
    if (error.code === 'forbidden') return t('mirror.errors.forbidden')
  }
  const detail = error.kind === 'rpc' ? t(`errors.rpc.${error.code ?? 'internal'}`, { defaultValue: t('errors.rpc.internal') }) : describeError(error, t)
  return `${t(step === 'code' ? 'mirror.errors.codeStep' : 'mirror.errors.linkStep')} ${detail}`
}
