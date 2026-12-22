import { describe, expect, it } from 'vitest'
import i18n from '@/i18n'
import { RpcCallError } from '@/transport/rpcClient'
import { describeError } from './errors'
import { unreachableLabel, unreachableReason, unreachableText } from './unreachable'

const t = i18n.t.bind(i18n)

describe('unreachableReason', () => {
  it('blames the node only when the hub said it is offline', () => {
    expect(unreachableReason('peer_offline')).toBe('node')
    expect(unreachableReason('hub_disconnected')).toBe('hub')
    expect(unreachableReason('hub_connecting')).toBe('connecting')
    expect(unreachableReason('hub_authed')).toBe('connecting')
    expect(unreachableReason('noise_handshaking')).toBe('connecting')
    expect(unreachableReason('noise_failed')).toBe('rejected')
    expect(unreachableReason('ready')).toBeNull()
  })
})

describe('unreachableText', () => {
  it('uses the caller\'s sentence for an offline node and the shared one otherwise', () => {
    expect(unreachableText(t, 'peer_offline', 'fork.offline')).toBe(i18n.t('fork.offline'))
    expect(unreachableText(t, 'hub_disconnected', 'fork.offline')).toBe(i18n.t('unreachable.hub'))
    expect(unreachableText(t, 'noise_handshaking', 'fork.offline')).toBe(i18n.t('unreachable.connecting'))
    expect(unreachableText(t, 'noise_failed', 'fork.offline')).toBe(i18n.t('unreachable.rejected'))
  })
})

describe('unreachableLabel', () => {
  it('is the short form of the same reasons', () => {
    expect(unreachableLabel(t, 'peer_offline')).toBe('Node offline')
    expect(unreachableLabel(t, 'hub_disconnected')).toBe('No hub connection')
    expect(unreachableLabel(t, 'hub_connecting')).toBe('Connecting')
    expect(unreachableLabel(t, 'noise_failed')).toBe('Not recognized')
  })
})

describe('describeError for a request that could not be sent', () => {
  const offline = (conn?: ConstructorParameters<typeof RpcCallError>[4]) => new RpcCallError('offline', 'x', undefined, undefined, conn)
  it('says whether it was the hub connection or the node', () => {
    expect(describeError(offline('hub_disconnected'), t)).toBe(i18n.t('errors.unreachable.hub'))
    expect(describeError(offline('hub_connecting'), t)).toBe(i18n.t('errors.unreachable.connecting'))
    expect(describeError(offline('noise_failed'), t)).toBe(i18n.t('errors.unreachable.rejected'))
    expect(describeError(offline('peer_offline'), t)).toBe(i18n.t('errors.nodeOffline'))
  })
  it('keeps the node wording when the hub returned the message or the state is unknown', () => {
    expect(describeError(new RpcCallError('undeliverable', 'x'), t)).toBe(i18n.t('errors.nodeOffline'))
    expect(describeError(offline(), t)).toBe(i18n.t('errors.nodeOffline'))
  })
})
