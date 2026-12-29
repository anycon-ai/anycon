import { useEffect, useRef, useState, type ReactNode } from 'react'
import { useBlocker, useNavigate } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { CircleCheck, Ellipsis, Lock } from 'lucide-react'
import { useNodes } from '@/stores/nodes'
import { resolveNodeParam, shortNodeId } from '@/lib/ids'
import { PageHeader } from '@/components/PageHeader'
import { Button } from '@/ui/Button'
import { Dialog } from '@/ui/Overlay'
import { Menu, MenuContent, MenuItem, MenuTrigger } from '@/ui/Menu'
import { cleanHintText } from '@/lib/hint'
import { flowName } from '../labels'
import type { Flow, FlowValidateResult } from '@/protocol'
import { Chip } from '@/ui/Misc'
import { issueTarget, issueText } from '../model/issues'
import { DeleteFlow, useNewFlow } from '../library/actions'
import { UseFlow } from '../library/UseFlow'
import { annotate, Control, Issues } from './Fields'
import { roleName } from './summary'
import { Outline } from './Outline'
import { Roles } from './Roles'
import { useEditor } from './useEditor'

export function EditorPage({ node, id }: { node: string; id: string }) {
  const { t } = useTranslation()
  const full = useNodes(s => resolveNodeParam(node, s.order))
  const entry = useNodes(s => full ? s.byId[full] : undefined)
  const navigate = useNavigate()
  const [identity, setIdentity] = useState<Identity>()
  return <div className="flex min-h-0 flex-1 flex-col">
    <PageHeader onBack={() => void navigate({ to: '/flows' })} crumbs={[{ label: t('flows.title'), to: { to: '/flows' } }, { label: identity?.name ?? t('flows.outline') }]}
      meta={identity?.mark && <Chip className="shrink-0" icon={identity.locked ? <Lock aria-hidden className="size-3" /> : undefined} testId="flow-mark">{identity.mark}</Chip>} />
    {full && entry?.info?.capabilities.flow_routing
      ? <Editor key={full + '/' + id} node={full} id={id} online={entry.conn === 'ready' && !entry.versionMismatch} identify={setIdentity} />
      : <p className="p-4">{t('flows.unsupported')}</p>}
  </div>
}

/** 顶栏上的身份：面包屑最后一段的名字，和旁边的标记（内置模板 · 只读、还没有保存、复制自「…」、按描述起草的）。 */
interface Identity { name: string; mark?: string; locked?: boolean }

export function Editor({ node, id, online, identify }: { node: string; id: string; online: boolean; identify?: (identity: Identity | undefined) => void }) {
  const { t } = useTranslation()
  const navigate = useNavigate()
  const create = useNewFlow(true)
  const [deleting, setDeleting] = useState<{ id: string; name: string }>()
  const [touched, setTouched] = useState(false)
  const nameInput = useRef<HTMLInputElement>(null)
  const edit = useEditor(node, id, online, flow => void navigate({
    to: '/flows/$node/$flow', params: { node: shortNodeId(node, useNodes.getState().order), flow }, replace: true, ignoreBlocker: true,
  }))
  const { doc, dirty, busy, locked, canSave, change } = edit
  const blank = !!doc?.fresh
  // 空白的新流程先要起名字。
  useEffect(() => { if (blank) nameInput.current?.focus() }, [blank])
  const guard = useBlocker({ shouldBlockFn: () => dirty, enableBeforeUnload: dirty, withResolver: true })
  const name = doc ? flowName(t, id, doc.flow.name) : deleting?.name ?? ''
  const title = !doc ? undefined : doc.flow.builtin ? name : cleanHintText(doc.flow.name, 80) || t('flows.untitled')
  const origin = doc?.origin
  const mark = !doc ? undefined : doc.flow.builtin ? t('flows.markBuiltin') : locked ? t('flows.readOnly') : id !== 'new' ? undefined
    : origin?.from ? t('flows.markCopy', { name: origin.from }) : origin?.drafted ? t('flows.markDrafted') : t('flows.notSaved')
  useEffect(() => { identify?.(title === undefined ? undefined : { name: title, mark, locked }) }, [identify, title, mark, locked])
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
  // 空白的新流程一进来名称就是空的：离开过名称框或者改过之后才说它不对。
  const quiet = !!doc.fresh && !touched
  const nameError = !quiet && (!flow.name.trim() || Array.from(flow.name.trim()).length > 80) ? t('flows.nameLength') : undefined
  const use = !edit.deleted && <UseFlow row={!flow.builtin} node={node} flow={flow} bounds={check?.bounds ?? flow.bounds} invalid={!!(check?.errors ?? flow.errors)?.length} unsaved={id === 'new' || dirty} />
  const top: ReactNode = flow.builtin && <div className="space-y-2 border-b border-border px-4 py-3 text-sm">
    <h2 className="text-lg font-semibold [overflow-wrap:anywhere]">{name}</h2>
    {/* 内置模板只读：页首横幅说明它能直接派发，要改先复制。 */}
    <div className="flex flex-wrap items-center gap-x-3 gap-y-2 rounded-lg border border-border bg-bg-subtle px-3 py-2.5">
      <Lock aria-hidden className="size-4 shrink-0 text-fg-muted" />
      <p className="min-w-[12rem] flex-1">{t('flows.builtinNote')}</p>
      <Button variant="primary" size="sm" className="pointer-coarse:h-11" disabled={!online} onClick={() => create(node, flow)}>{t('flows.copyToEdit')}</Button>
      {use}
    </div>
  </div>
  return <>
    {deleteDialog}
    {/* 名称栏按自身宽度排（左栏占掉多少不一定）：窄时名称独占一行，保存和「…」一行，「用这份流程…」和它的原因一行；
        宽时排成一行，原因插在状态左边，只让名称框变窄，行高和右边的控件都不动。 */}
    {top || <div className="@container border-b border-border px-4 py-2 text-sm"><div className="flex flex-wrap items-end gap-2">
      <div className="min-w-0 flex-1 basis-full @3xl:min-w-[12rem] @3xl:basis-0"><Issues value={quiet ? [] : issues.filter(i => !i.node)}>
        <Control readOnly={locked || busy} label={t('flows.name')} path="name" value={flow.name} inputRef={nameInput}
          placeholder={t('flows.namePlaceholder')} onChange={name => { setTouched(true); change({ ...flow, name }) }} onBlur={() => setTouched(true)} error={nameError} />
      </Issues></div>
      {!locked && <>
        <span role="status" className="py-2 text-xs text-fg-muted @3xl:order-2">{t(busy ? 'flows.saving' : id === 'new' ? 'flows.notSaved' : dirty ? 'flows.unsaved' : 'flows.saved')}</span>
        <Button className="@3xl:order-2" variant="primary" loading={busy} disabled={!canSave || (!edit.deleted && doc.conflict != null)} onClick={() => void edit.save()}>{t(edit.deleted ? 'flows.saveAsNew' : 'common.save')}</Button>
      </>}
      {use}
      {id !== 'new' && !edit.deleted && !edit.recovered && <Menu>
        <MenuTrigger asChild><Button className="ml-auto @3xl:order-4 @3xl:ml-0" size="icon" disabled={busy} aria-label={t('flows.more')}><Ellipsis className="size-4" /></Button></MenuTrigger>
        <MenuContent align="end">
          <MenuItem disabled={!online} onSelect={() => create(node, flow)}>{t('flows.copy')}</MenuItem>
          <MenuItem danger disabled={!online} onSelect={() => setDeleting({ id, name })}>{t('flows.delete')}</MenuItem>
        </MenuContent>
      </Menu>}
    </div></div>}
    <div className="flex min-h-0 flex-1 flex-col overflow-y-auto bg-bg-subtle">
      <div className="mx-auto w-full max-w-page-medium flex-1 space-y-6 px-3 py-5 text-sm sm:px-4 md:px-6 md:py-7">
        {!online && <p role="status">{t('flows.offline')}</p>}
        {locked && !flow.builtin && <p className="rounded-md bg-bg-muted p-3">{t('flows.unknownNote')}</p>}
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
        <fieldset className="min-w-0 space-y-8" disabled={busy}>
          <Roles {...props} locked={locked} />
          <Outline {...props} warnings={check?.warnings} locked={locked} online={online} />
        </fieldset>
      </div>
      <Checked flow={flow} check={check} pending={!doc.check && !doc.failed && online && !locked} />
    </div>
    {guard.status === 'blocked' && <Dialog open onOpenChange={() => guard.reset()} title={t('flows.leave')} closeLabel={t('common.close')}>
      <div className="flex justify-end gap-2"><Button onClick={guard.reset}>{t('common.cancel')}</Button>
        <Button variant="danger" onClick={guard.proceed}>{t('flows.leaveConfirm')}</Button></div>
    </Dialog>}
  </>
}

/**
 * 检查结果：编辑器滚动区域底部常驻的一条。几处待填写、几处要改、几处提醒，没有错误时写最坏次数；
 * 整份定义的问题（没有 `node` 的）在这里写全文。
 */
function Checked({ flow, check, pending }: { flow: Flow; check?: FlowValidateResult; pending: boolean }) {
  const { t } = useTranslation()
  const problems = annotate(flow, [...check?.errors ?? [], ...check?.warnings ?? []], check?.warnings)
  const errors = problems.filter(p => !p.warning)
  const todo = errors.filter(p => p.missing).length
  const wrong = errors.length - todo
  const warned = problems.length - errors.length
  const global = problems.filter(p => !p.node)
  const bounds = !errors.length && check?.bounds
  const dot = <span aria-hidden className="text-fg-subtle">·</span>
  return <section aria-live="polite" aria-label={t('flows.validation')} className="sticky bottom-0 z-10 border-t border-border bg-bg pb-safe-2">
    <div className="mx-auto max-w-page-medium space-y-1.5 px-3 pt-2 text-xs sm:px-4 md:px-6">
      {!!global.length && <ul className="scroll-thin max-h-32 space-y-1 overflow-y-auto">
        {global.map((p, i) => {
          const target = issueTarget(p)
          const text = p.missing ? t(`flows.missing.${p.missing}`) : issueText(t, p)
          return <li key={i} className={p.warning ? 'text-fg-muted' : p.missing ? 'text-fg' : 'text-danger'}>
            {target.row === 'role' && target.id && target.id !== '?' ? roleName(t, flow, target.id) + ': ' : ''}{text}
          </li>
        })}
      </ul>}
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1">
        {check && !problems.length && <Chip tone="success" icon={<CircleCheck aria-hidden className="size-3.5" />}>{t('flows.noProblems')}</Chip>}
        {!!todo && <Chip tone="warning">{t('flows.incompleteCount', { count: todo })}</Chip>}
        {!!wrong && <Chip tone="danger">{t('flows.errorCount', { count: wrong })}</Chip>}
        {!!warned && <Chip tone="info">{t('flows.warningCount', { count: warned })}</Chip>}
        {!!errors.length && <span className="text-fg-muted">{t('flows.fix')}</span>}
        {bounds && <>
          <span className="text-fg-muted">{t('flows.worstCase', { count: bounds.max_dispatches })}</span>
          {bounds.max_parallel > 1 && <>{dot}<span className="text-fg-muted">{t('flows.parallelBound', { n: bounds.max_parallel })}</span></>}
          {!!bounds.max_judge_calls && <>{dot}<span className="text-fg-muted">{t('flows.judgeBound', { n: bounds.max_judge_calls })}</span></>}
        </>}
        {pending && <span className="text-fg-muted">{t('flows.validating')}</span>}
      </div>
    </div>
  </section>
}
