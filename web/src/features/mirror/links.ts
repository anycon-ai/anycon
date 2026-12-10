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

type MirrorLinkStep = 'code' | 'link'
type MirrorLinkAttempt = { link: MirrorLink } | { step: MirrorLinkStep; error: unknown }

// 每次提交都取新短码，只在这次调用中把它交给项目节点。
export async function addMirrorLink(nodeId: string, peerId: string, confirm?: string): Promise<MirrorLinkAttempt> {
  let code: string
  try {
    code = (await rpc().request<NodeMirrorLinkCodeResult>(peerId, 'node.mirror_link_code', {})).code
  } catch (error) {
    return { step: 'code', error }
  }
  try {
    const params: MirrorLinkParams = { code, node_id: peerId, ...(confirm === undefined ? {} : { confirm }) }
    return { link: await rpc().request<MirrorLink>(nodeId, 'mirror.link', params, 75_000) }
  } catch (error) {
    return { step: 'link', error }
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
  offline: 'mirror.errors.sameHub',
  peer_gone: 'mirror.errors.sameHub',
  hub_changed: 'mirror.errors.hubChanged',
  hub_unsupported: 'mirror.errors.hubUnsupported',
  target_off: 'mirror.targetOff',
  source_off: 'mirror.blocked.sourceOff',
  not_paired: 'mirror.errors.deviceNotPaired',
  quota: 'pair.errors.quota',
  rate_limited: 'twinLinks.errors.pairBusy',
  protocol_mismatch: 'mirror.errors.hubProtocolMismatch',
  suspended: 'errors.api.account_suspended',
  shutting_down: 'mirror.errors.shuttingDown',
  node_id: 'mirror.errors.pickRequired',
  key_mismatch: 'mirror.errors.keyMismatch',
  pair_failed: 'mirror.errors.pairFailed',
} as const

function isMirrorLinkReason(reason: string): reason is keyof typeof MIRROR_LINK_ERRORS {
  return Object.hasOwn(MIRROR_LINK_ERRORS, reason)
}

export function describeMirrorLinkError(error: unknown, t: TFunction, step: MirrorLinkStep): string {
  if (!(error instanceof RpcCallError)) return t(step === 'code' ? 'mirror.errors.codeStep' : 'mirror.errors.linkStep')
  if (step === 'link' && (error.kind === 'offline' || error.kind === 'undeliverable')) return describeError(error, t)
  if (error.kind === 'rpc') {
    if (step === 'code') {
      if (error.reason === 'not_paired') return t('errors.linkCodeNotPaired', { node: t('mirror.errors.codeNode') })
      if (error.reason === 'offline' || error.reason === 'peer_gone' || (error.code === 'unsupported' && !error.reason)) return t('mirror.errors.codeNoHub')
      if (error.reason === 'timeout' || error.reason === 'not_found') return `${t('mirror.errors.codeStep')} ${describeError(error, t)}`
    }
    if (error.reason && isMirrorLinkReason(error.reason)) return t(MIRROR_LINK_ERRORS[error.reason])
    const shared = linkPairingErrorKey(error)
    if (shared) return t(shared)
    if (error.code === 'forbidden' && !error.reason) return t('mirror.errors.forbidden')
  }
  const detail = error.kind === 'rpc' ? t(`errors.rpc.${error.code ?? 'internal'}`, { defaultValue: t('errors.rpc.internal') }) : describeError(error, t)
  return `${t(step === 'code' ? 'mirror.errors.codeStep' : 'mirror.errors.linkStep')} ${detail}`
}
