// `node.security_event`：接入、口令、Twin 和镜像连接、本地直连的安全提醒。
// toast 的「查看」按事件打开节点设置的「接入」或「设备」标签。后台系统通知的文案见 `./pushText.ts`。
import type { TFunction } from 'i18next'
import type { EnrollMethod, NodeDevicesResult, NodeSecurityEvent, SecurityEventKind } from '@/protocol'
import { refreshNodeInfo } from '@/features/spaces/manage'
import { warnOnError } from '@/lib/log'
import { cleanHintText } from '@/lib/hint'
import { shortNodeId } from '@/lib/ids'
import { navigateTo } from '@/lib/navigate'
import { useEnroll } from '@/stores/enroll'
import { useHub } from '@/stores/hub'
import { useNodes } from '@/stores/nodes'
import { toast } from '@/stores/ui'
import { rpc } from '@/transport/instance'
import i18n from '@/i18n'

const KINDS: ReadonlySet<string> = new Set<SecurityEventKind>([
  'device_enrolled', 'password_failures', 'password_locked', 'password_changed', 'settings_changed',
  'twin_linked', 'twin_unlinked',
  'mirror_source_linked', 'mirror_source_unlinked', 'mirror_target_linked', 'mirror_target_unlinked',
  'mirror_target_trust_on', 'mirror_target_trust_off',
  'direct_enabled', 'direct_disabled',
])

export function parseSecurityEvent(v: unknown): NodeSecurityEvent | null {
  if (typeof v !== 'object' || v === null) return null
  const o = v as Record<string, unknown>
  if (typeof o.kind !== 'string' || !KINDS.has(o.kind) || typeof o.ts_ms !== 'number') return null
  return v as NodeSecurityEvent
}

export interface SecurityTextContext {
  /** 节点名。 */
  node: string
  /** 设备 id → 显示名；认不出的返回 undefined。 */
  deviceName: (id: string) => string | undefined
}

/** 设备显示名：`local` 是节点本机的 CLI，认不出的设备显示成一个短 id，没有就是「某台设备」。 */
function who(t: TFunction, id: string | null | undefined, ctx: SecurityTextContext): string {
  if (!id) return t('security.someone')
  if (id === 'local') return t('security.local')
  return cleanHintText(ctx.deviceName(id)) || id.slice(0, 8)
}

const METHODS: Record<EnrollMethod, string> = { scan: 'security.method.scan', code: 'security.method.code', password: 'security.method.password' }

/** 事件 → 给人看的一句话。 */
export function securityText(t: TFunction, ev: NodeSecurityEvent, ctx: SecurityTextContext): string {
  const node = cleanHintText(ctx.node) || t('security.thisNode')
  const device = cleanHintText(ev.device_name) || t('security.unknownDevice')
  switch (ev.kind) {
    case 'device_enrolled':
      return t('security.deviceEnrolled', {
        device,
        node,
        via: ev.method ? ` (${t(METHODS[ev.method])})` : '',
      })
    case 'password_failures':
      return t('security.passwordFailures', { node, count: ev.failures ?? 3 })
    case 'password_locked':
      return t('security.passwordLocked', { node })
    case 'password_changed':
      return ev.password_set === false ? t('security.passwordCleared', { node, who: who(t, ev.by_device, ctx) }) : t('security.passwordChanged', { node, who: who(t, ev.by_device, ctx) })
    case 'settings_changed':
      return t('security.settingsChanged', { node, who: who(t, ev.by_device, ctx) })
    case 'twin_linked':
      return t('security.twinLinked', { node, device, who: who(t, ev.by_device, ctx) })
    case 'twin_unlinked':
      return t('security.twinUnlinked', { node, device, who: who(t, ev.by_device, ctx) })
    case 'direct_enabled':
      return t('security.directEnabled', { node, who: who(t, ev.by_device, ctx) })
    case 'direct_disabled':
      return t('security.directDisabled', { node, who: who(t, ev.by_device, ctx) })
    case 'mirror_source_linked':
      return t('security.mirrorSourceLinked', { node, device })
    case 'mirror_source_unlinked':
      return t('security.mirrorSourceUnlinked', { node, device })
    case 'mirror_target_linked':
      return t('security.mirrorTargetLinked', { node, device })
    case 'mirror_target_unlinked':
      return t('security.mirrorTargetUnlinked', { node, device })
    case 'mirror_target_trust_on':
      return t('security.mirrorTargetTrustOn', { node, device, who: who(t, ev.by_device, ctx) })
    case 'mirror_target_trust_off':
      return t('security.mirrorTargetTrustOff', { node, device, who: who(t, ev.by_device, ctx) })
    case 'unknown':
      return t('security.unknownEvent', { node })
  }
}

export function handleSecurityEvent(nodeId: string, params: unknown): void {
  const ev = parseSecurityEvent(params)
  if (!ev) {
    console.warn('anycon: ignored a malformed node.security_event')
    return
  }
  useEnroll.getState().bumpSecurity(nodeId) // 「接入」标签打开着的话重新读状态
  const nodes = useNodes.getState()
  const entry = nodes.byId[nodeId]
  const self = useHub.getState().snapshot.deviceId
  const mirrorSource = ev.kind === 'mirror_source_linked' || ev.kind === 'mirror_source_unlinked'
  const mirrorTarget =
    ev.kind === 'mirror_target_linked' ||
    ev.kind === 'mirror_target_unlinked' ||
    ev.kind === 'mirror_target_trust_on' ||
    ev.kind === 'mirror_target_trust_off'
  // 新设备加入后，设备列表要补一次
  if (ev.kind === 'device_enrolled' || ev.kind === 'twin_linked' || ev.kind === 'twin_unlinked' || mirrorSource)
    rpc()
      .request<NodeDevicesResult>(nodeId, 'node.devices', {})
      .then((r) => useNodes.getState().setDevices(nodeId, r.devices))
      .catch((e: unknown) => console.warn('anycon: could not refresh the device list after a new device enrolled', e))
  const direct = ev.kind === 'direct_enabled' || ev.kind === 'direct_disabled'
  if (direct) refreshNodeInfo(nodeId).catch(warnOnError('refresh node.info after local direct changed'))
  if (ev.kind === 'settings_changed' && (entry?.info?.capabilities.mirror_source || entry?.info?.capabilities.mirror_target)) {
    refreshNodeInfo(nodeId).catch(warnOnError('refresh node.info after changing node settings'))
  }
  // 自己改的不用再提醒自己
  if ((direct || mirrorSource || mirrorTarget || ev.kind === 'password_changed' || ev.kind === 'settings_changed' || ev.kind === 'twin_linked' || ev.kind === 'twin_unlinked') && ev.by_device && ev.by_device === self) return
  const text = securityText(i18n.t.bind(i18n), ev, {
    node: entry?.name ?? '',
    deviceName: (id) => entry?.devices.find((d) => d.device_id === id)?.name,
  })
  const order = nodes.order
  const tab = mirrorTarget ? 'mirror' : direct || mirrorSource ? 'devices' : 'enroll'
  toast.info(text, { label: i18n.t('security.review'), run: () => navigateTo(`/n/${shortNodeId(nodeId, order)}/settings?tab=${tab}`) })
}
