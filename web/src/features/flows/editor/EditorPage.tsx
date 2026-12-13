import { useState } from 'react'
import { useBlocker, useNavigate } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { Ellipsis } from 'lucide-react'
import { useNodes } from '@/stores/nodes'
import { resolveNodeParam, shortNodeId } from '@/lib/ids'
import { PageHeader } from '@/components/PageHeader'
import { Button } from '@/ui/Button'
import { Dialog } from '@/ui/Overlay'
import { Menu, MenuContent, MenuItem, MenuTrigger } from '@/ui/Menu'
import { flowName } from '../labels'
import { issueText } from '../model/issues'
import { DeleteFlow, useNewFlow } from '../library/actions'
import { Control, Issues, section } from './Fields'
import { Outline } from './Outline'
import { Roles } from './Roles'
import { useEditor } from './useEditor'

export function EditorPage({ node, id }: { node: string; id: string }) {
  const { t } = useTranslation()
  const full = useNodes(s => resolveNodeParam(node, s.order))
  const entry = useNodes(s => full ? s.byId[full] : undefined)
  const navigate = useNavigate()
  return <div className="flex min-h-0 flex-1 flex-col">
    <PageHeader onBack={() => void navigate({ to: '/flows' })} crumbs={[{ label: t('flows.title'), to: { to: '/flows' } }, { label: t('flows.outline') }]} />
    {full && entry?.info?.capabilities.flow_routing
      ? <Editor key={full + '/' + id} node={full} id={id} online={entry.conn === 'ready' && !entry.versionMismatch} />
      : <p className="p-4">{t('flows.unsupported')}</p>}
  </div>
}

export function Editor({ node, id, online }: { node: string; id: string; online: boolean }) {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const create = useNewFlow(true)
  const [deleting, setDeleting] = useState<{ id: string; name: string }>()
  const edit = useEditor(node, id, online, flow => void navigate({
    to: '/flows/$node/$flow', params: { node: shortNodeId(node, useNodes.getState().order), flow }, replace: true, ignoreBlocker: true,
  }))
  const { doc, dirty, busy, locked, canSave, change } = edit
  const guard = useBlocker({ shouldBlockFn: () => dirty, enableBeforeUnload: dirty, withResolver: true })
  const name = doc ? flowName(t, id, doc.flow.name) : deleting?.name ?? ''
  // 删除期间定义可能被替换或移除，由对话框决定何时关闭并显示请求错误。
  const deleteDialog = deleting && <DeleteFlow node={node} id={deleting.id} missing={edit.deleted}
    name={name} close={() => setDeleting(undefined)} done={() => void navigate({ to: '/flows', ignoreBlocker: true })} />
  if (!doc) return <>{deleteDialog}<div role="status" className="p-4">
    {edit.loadError || t(edit.deleted ? 'flows.gone' : online ? 'common.loading' : 'flows.offline')}
    {edit.loadError && <Button disabled={!online} onClick={edit.retryRead}>{t('todos.retry')}</Button>}</div></>
  const { flow } = doc
  const check = doc.check ?? doc.preview
  const issues = [...check?.errors ?? [], ...check?.warnings ?? []]
  const props = { node, flow, change, issues, fresh: !!doc.fresh }
  return <>
    {deleteDialog}
    <div className="flex flex-wrap items-end gap-2 border-b border-border px-4 py-2 text-sm">
      <div className="min-w-0 flex-1"><Issues value={issues.filter(i => !i.node)}>
        <Control readOnly={locked || busy} label={t('flows.name')} path="name" value={flow.builtin ? name : flow.name} onChange={name => change({ ...flow, name })}
          error={!flow.name.trim() || Array.from(flow.name.trim()).length > 80 ? t('flows.nameLength') : undefined} />
      </Issues></div>
      {!locked && <>
        <span role="status" className="py-2 text-xs text-fg-muted">{t(busy ? 'flows.saving' : id === 'new' ? 'flows.notSaved' : dirty ? 'flows.unsaved' : 'flows.saved')}</span>
        <Button variant="primary" loading={busy} disabled={!canSave || (!edit.deleted && doc.conflict != null)} onClick={() => void edit.save()}>{t(edit.deleted ? 'flows.saveAsNew' : 'common.save')}</Button>
      </>}
      {id !== 'new' && !edit.deleted && !edit.recovered && <Menu>
        <MenuTrigger asChild><Button size="icon" disabled={busy} aria-label={t('flows.more')}><Ellipsis className="size-4" /></Button></MenuTrigger>
        <MenuContent align="end">
          <MenuItem disabled={!online} onSelect={() => create(node, flow)}>{t('flows.copy')}</MenuItem>
          {!flow.builtin && <MenuItem danger disabled={!online} onSelect={() => setDeleting({ id, name })}>{t('flows.delete')}</MenuItem>}
        </MenuContent>
      </Menu>}
    </div>
    <div className="min-h-0 flex-1 overflow-y-auto">
      <div className="mx-auto max-w-6xl space-y-4 p-4 text-sm md:p-6">
        {!online && <p role="status">{t('flows.offline')}</p>}
        {locked && <p className="rounded-md bg-bg-subtle p-3">{t(flow.builtin ? 'flows.builtinNote' : 'flows.unknownNote')}{' '}
          {flow.builtin && <Button disabled={!online} onClick={() => create(node, flow)}>{t('flows.copy')}</Button>}</p>}
        {doc.drafted && <div className="rounded-md bg-info-subtle p-3">{t('flows.drafted')} <Button size="sm" onClick={edit.dismissDraft}>{t('common.dismiss')}</Button></div>}
        {edit.deleted && <p className="rounded-md bg-warning-subtle p-3" role="alert">{t('flows.deletedElsewhere')}</p>}
        {!edit.deleted && (edit.changed || doc.conflict != null) && <div role="alert" className="space-y-2 rounded-md bg-warning-subtle p-3">
          <p>{t('flows.changed')}</p>
          {doc.conflict != null && <div className="flex flex-wrap gap-2">
            <Button disabled={busy || !online} onClick={edit.reload}>{t('flows.reload')}</Button>
            <Button disabled={!canSave || busy} onClick={() => void edit.save(doc.conflict)}>{t('flows.overwrite')}</Button>
          </div>}
        </div>}
        {edit.loadError && <p className="text-danger" role="alert">{edit.loadError}
          <Button disabled={!online} onClick={edit.retryRead}>{t('todos.retry')}</Button></p>}
        {doc.failed && <p className="text-danger" role="alert">{doc.failed}
          {!doc.check && <Button disabled={!online} onClick={edit.retry}>{t('todos.retry')}</Button>}</p>}
        <fieldset className="min-w-0 space-y-6" disabled={busy}>
          <fieldset disabled={locked} className="min-w-0"><Roles {...props} /></fieldset>
          <Outline {...props} warnings={check?.warnings} locked={locked} online={online} />
        </fieldset>
        <section aria-live="polite" className="space-y-2 rounded-lg bg-bg-subtle p-4">
          <h2 className={section}>{t('flows.validation')}</h2>
          {issues.filter(i => !i.node).map((issue, i) => <p key={i}>{issue.field} {issueText(t, issue)}</p>)}
          {check?.errors.length ? <p>{t('flows.fix')}</p> : check?.bounds ? <>
            <p>{t('flows.worstCase', { count: check.bounds.max_dispatches })}</p>
            {check.bounds.max_parallel > 1 && <p>{t('flows.parallelBound', { n: check.bounds.max_parallel })}</p>}
            {!!check.bounds.max_judge_calls && <p>{t('flows.judgeBound', { n: check.bounds.max_judge_calls })}</p>}
          </> : !doc.check && !doc.failed && online && !locked && <p>{t('flows.validating')}</p>}
        </section>
      </div>
    </div>
    {guard.status === 'blocked' && <Dialog open onOpenChange={() => guard.reset()} title={t('flows.leave')} closeLabel={t('common.close')}>
      <div className="flex justify-end gap-2"><Button onClick={guard.reset}>{t('common.cancel')}</Button>
        <Button variant="danger" onClick={guard.proceed}>{t('flows.leaveConfirm')}</Button></div>
    </Dialog>}
  </>
}
