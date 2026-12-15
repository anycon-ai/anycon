import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { METHODS, type Flow, type FlowValidateResult } from '@/protocol'
import { useNodes } from '@/stores/nodes'
import { uuid } from '@/lib/ids'
import { rpc } from '@/transport/instance'
import { RpcCallError } from '@/transport/rpcClient'
import { clearSeed, onFlowChanged, pending, recordSave, useLibraries } from '../library/store'
import { flowError } from '../errors'
import { normalizeFlow } from '../model/outline'
import { understood } from '../model/issues'

interface Document {
  flow: Flow
  base?: Flow
  check?: FlowValidateResult
  preview?: FlowValidateResult
  drafted?: boolean
  /** 没保存的新流程从哪来：复制的来源名（只在内存里）、是不是按描述起草的。关掉起草提示不影响它。 */
  origin?: { from?: string; drafted?: boolean }
  fresh?: boolean
  conflict?: number
  failed?: string
}

function loaded(flow: Flow): Document {
  return { flow, base: flow, check: { bounds: flow.bounds, errors: flow.errors ?? [], warnings: flow.warnings ?? [] } }
}

function blank(node: string, parallel: boolean): Document {
  const initial = pending(node)
  if (initial) {
    const { flow, drafted, from } = initial
    // 起草返回的问题先显示，只有当前定义的校验回复才能启用保存。
    return { flow, drafted, origin: { from, drafted }, preview: drafted || !understood(flow, parallel) ? loaded(flow).check : undefined }
  }
  const flow: Flow = { id: uuid(), name: '', roles: { role: {} }, format: 1, body: [{ kind: 'agent', id: 'agent', role: 'role', prompt: '' }] }
  return { flow, base: flow, fresh: true }
}

export function useEditor(node: string, id: string, online: boolean, saved: (id: string) => void) {
  const { t } = useTranslation()
  const parallel = useNodes(s => s.byId[node]?.info?.capabilities.flow_parallel === true)
  const creating = id === 'new'
  const [doc, set] = useState<Document | undefined>(() => creating ? blank(node, parallel) : undefined)
  const [busy, setBusy] = useState(false)
  const [loadError, setLoadError] = useState('')
  const [reload, setReload] = useState(0)
  const [retry, setRetry] = useState(0)
  const recoveryId = useRef<string | undefined>(undefined)
  // 恢复状态跟随当前路由，撤销编辑重建文档时也要保留。
  const [recovered, setRecovered] = useState(false)
  const listed = useLibraries(s => {
    const library = s.nodes[node]
    return library?.items?.find(x => x.id === id)?.updated_ms ?? library?.versions?.[id]
  })
  // 重连后整表里缺少这份流程时再问节点一次，即使有本地改动也要查。只有 not_found 或删除通知能确认删除。
  const revision = useLibraries(s => s.nodes[node]?.items ? s.nodes[node]?.revision ?? 0 : undefined)
  const [verified, setVerified] = useState<{ revision: number; version: number }>()
  const [lastDeleted, setLastDeleted] = useState(false)
  const missing = listed === undefined && revision !== undefined
  const version = missing && verified?.revision === revision ? verified.version : listed
  const probe = missing && version === undefined
  const dirty = !!doc && (!doc.base || JSON.stringify(normalizeFlow(doc.base)) !== JSON.stringify(normalizeFlow(doc.flow)))
  const needsCheck = creating || dirty
  const locked = !!doc && (!!doc.flow.builtin || !understood(doc.flow, parallel))
  const flow = doc?.flow
  const baseline = doc?.base?.updated_ms
  // 整表刷新会清空通知记录，补读完成前仍按上次确认的删除状态保存。
  const deleted = !creating && !recovered && (version === undefined ? lastDeleted : version === null)
  const changed = !creating && !recovered && dirty && typeof version === 'number' && version > (baseline ?? 0)

  useEffect(() => { if (creating) clearSeed(node) }, [creating, node])

  useEffect(() => {
    if (version !== undefined) setLastDeleted(version === null)
    setLoadError('')
    // 存成新流程后，路由替换前不再处理旧流程的通知或补读。
    if (creating || recovered || busy) return
    if (deleted && !dirty) set(undefined)
    const upToDate = baseline !== undefined && (version == null || baseline >= version)
    if (!online || (!probe && (deleted || dirty || upToDate))) return
    let live = true
    void rpc().request<Flow>(node, METHODS.FLOW_GET, { id }).then(result => {
      if (!live) return
      if (probe) setVerified({ revision, version: result.updated_ms ?? 0 })
      if (!dirty) set(loaded(result))
    }, cause => {
      if (!live) return
      if (cause instanceof RpcCallError && cause.code === 'not_found') onFlowChanged(node, { id, deleted: true })
      else setLoadError(t('flows.loadFailed'))
    })
    return () => { live = false }
  }, [node, id, creating, recovered, dirty, online, busy, reload, version, baseline, deleted, probe, revision, t])

  useEffect(() => {
    if (!online || !flow || locked || !needsCheck || doc?.check) return
    let live = true
    const timer = setTimeout(() => {
      const { id, name, format, roles, body } = normalizeFlow(flow)
      void rpc().request<FlowValidateResult>(node, METHODS.FLOW_VALIDATE, { flow: { id, name, format, roles, body } }).then(check => {
        if (live) set(prev => prev?.flow === flow ? { ...prev, check, preview: undefined, failed: undefined } : prev)
      }, () => {
        if (live) set(prev => prev?.flow === flow ? { ...prev, failed: t('flows.validateFailed') } : prev)
      })
    }, 400)
    return () => { live = false; clearTimeout(timer) }
  }, [node, online, flow, needsCheck, locked, doc?.check, retry, t])

  function change(next: Flow) {
    if (!doc || locked || busy || doc.flow === next) return
    if (!creating && doc.base && JSON.stringify(normalizeFlow(doc.base)) === JSON.stringify(normalizeFlow(next))) set({ ...loaded(doc.base), flow: next })
    else if (JSON.stringify(normalizeFlow(doc.flow)) === JSON.stringify(normalizeFlow(next))) set({ ...doc, flow: next, failed: undefined })
    else set({ ...doc, flow: next, failed: undefined, check: undefined, preview: undefined })
  }

  const valid = !!doc?.check && !doc.check.errors.length
  const canSave = needsCheck && online && !locked && valid
  async function save(overwrite?: number) {
    if (!doc || busy || !canSave) return
    setBusy(true)
    try {
      const { body, roles, format, name } = normalizeFlow(doc.flow)
      const target = deleted ? (recoveryId.current ??= uuid()) : doc.flow.id
      const result = await rpc().request<Flow>(node, METHODS.FLOW_PUT, {
        flow: { id: target, name, format, roles, body }, ...(!deleted && (!creating || overwrite != null) && { if_updated_ms: overwrite ?? baseline }),
      })
      recordSave(node, result)
      if (deleted) setRecovered(true)
      set(loaded(result))
      if ((creating || deleted) && target) saved(target)
    } catch (cause) {
      const err = cause instanceof RpcCallError ? cause : undefined
      const issues = err?.rpc?.data?.issues
      if (err?.code === 'not_found' && !creating && !deleted) onFlowChanged(node, { id, deleted: true })
      else if (err?.reason === 'changed' && err.updatedMs != null) set({ ...doc, conflict: err.updatedMs })
      else {
        const message = err?.reason === 'too_many' ? t('flows.tooMany') : err?.code === 'not_found' ? t('flows.gone')
          : err?.code === 'forbidden' ? t('flows.forbidden') : err?.code === 'unsupported' ? t('flows.issue.unsupported') : flowError(cause, t)
        set({ ...doc, failed: message, check: issues?.length ? { errors: issues, warnings: [] } : doc.check })
      }
    } finally { setBusy(false) }
  }
  return { doc, busy, dirty, locked, change, canSave, save, loadError, changed, deleted, recovered,
    retryRead: () => setReload(n => n + 1),
    dismissDraft: () => doc && set({ ...doc, drafted: false }),
    reload: () => { set(undefined); setReload(n => n + 1) },
    retry: () => { if (doc) set({ ...doc, failed: undefined }); setRetry(n => n + 1) },
  }
}
