import { useId, useState, type ReactNode } from 'react'
import { useTranslation } from 'react-i18next'
import { FilePlus2, LayoutTemplate, WandSparkles } from 'lucide-react'
import { useNodes } from '@/stores/nodes'
import { cleanHintText } from '@/lib/hint'
import { unreachableLabel, unreachableText } from '@/lib/unreachable'
import { Button } from '@/ui/Button'
import { Chip } from '@/ui/Misc'
import { Dialog } from '@/ui/Overlay'
import { JudgeMissing } from '../Checks'
import { flowName } from '../labels'
import { useCopyFlow, useNewFlow, useStarts } from './actions'
import { FlowFacts, useTemplateDescription } from './rows'
import { syncLibrary, useLibrary } from './store'
import { Select, SelectOption } from '@/ui/Select'

/**
 * 「新建流程」：先选起点——从内置模板开始（推荐）、用一句话起草、从空白开始。勾了多个节点时节点也在这里选。
 * 节点不在线、没有判断后端时，对应的起点禁用并写明原因。
 */
export function NewFlowDialog({ nodes, initial, draft, close }: {
  nodes: string[]; initial?: string; draft: (node: string) => void; close: () => void
}) {
  const { t } = useTranslation()
  const byId = useNodes(s => s.byId)
  const up = (id: string) => byId[id]?.conn === 'ready' && !byId[id]?.versionMismatch
  const [node, setNode] = useState(() => initial ?? nodes.find(up) ?? nodes[0] ?? '')
  const { online, judge } = useStarts(node)
  const { items, failed } = useLibrary(node, !!node)
  const templates = items?.filter(item => item.builtin)
  const { copy, copying, error } = useCopyFlow(node)
  const create = useNewFlow()
  const describe = useTemplateDescription()
  const base = useId()
  const offline = !online && <p className="text-xs text-fg-muted">{unreachableText(t, byId[node]?.conn, 'flows.nodeOffline')}</p>
  return <Dialog open size="lg" title={t('flows.new')} description={t('flows.newHint')} closeLabel={t('common.close')} onOpenChange={open => !open && close()}>
    <div className="space-y-3 text-sm">
      {nodes.length > 1 && <label className="block space-y-1 font-medium">{t('flows.chooseNode')}
        <Select value={node} onValueChange={setNode}>
          {nodes.map(id => <SelectOption key={id} value={id}>{cleanHintText(byId[id]?.name) || id.slice(0, 8)}{!up(id) && ' · ' + unreachableLabel(t, byId[id]?.conn)}</SelectOption>)}
        </Select>
      </label>}
      <Option icon={<LayoutTemplate className="size-4" />} title={<>{t('flows.fromTemplate')} <Chip tone="accent">{t('flows.recommended')}</Chip></>} hint={t('flows.fromTemplateHint')} id={base + '-template'}>
        {offline}
        {failed && <p role="alert" className="text-xs">{t('flows.loadFailed')} <Button size="sm" disabled={!online} onClick={() => void syncLibrary(node)}>{t('todos.retry')}</Button></p>}
        {online && !failed && !items && <p role="status" className="text-xs text-fg-muted">{t('common.loading')}</p>}
        {!!templates?.length && <ul aria-labelledby={base + '-template'} className="space-y-2">
          {templates.map(item => {
            const name = flowName(t, item.id, item.name)
            const text = describe(item.id)
            return <li key={item.id}>
              <button type="button" disabled={!online || !!copying} onClick={() => copy(item.id)}
                className="block w-full space-y-1 rounded-md border border-border bg-surface px-3 py-2 text-left hover:border-border-strong hover:bg-bg-hover active:bg-bg-muted disabled:cursor-not-allowed disabled:opacity-60 disabled:hover:bg-surface">
                <span className="block font-semibold">{name}</span>
                {text && <span className="block text-xs text-fg-muted">{text}</span>}
                <FlowFacts item={item} />
              </button>
            </li>
          })}
        </ul>}
        {copying && <p role="status" className="text-xs text-fg-muted">{t('common.loading')}</p>}
        {error && <p role="alert" className="text-xs text-danger">{error}</p>}
      </Option>
      <Option icon={<WandSparkles className="size-4" />} title={t('flows.draftTitle')} hint={t('flows.draftLead')} id={base + '-draft'}
        action={<Button disabled={!online || !judge} onClick={() => draft(node)} aria-describedby={base + '-draft'}>{t('flows.draftStart')}</Button>}>
        {offline || (!judge && <JudgeMissing node={node} />)}
      </Option>
      <Option icon={<FilePlus2 className="size-4" />} title={t('flows.blank')} hint={t('flows.blankHint')} id={base + '-blank'}
        action={<Button disabled={!online} onClick={() => create(node)} aria-describedby={base + '-blank'}>{t('flows.blankStart')}</Button>}>
        {offline}
      </Option>
    </div>
  </Dialog>
}

function Option({ icon, title, hint, id, action, children }: { icon: ReactNode; title: ReactNode; hint: string; id: string; action?: ReactNode; children?: ReactNode }) {
  return <section aria-labelledby={id} className="space-y-2 rounded-lg border border-border bg-bg-subtle p-3">
    <div className="flex flex-wrap items-start gap-x-3 gap-y-2">
      <span aria-hidden className="flex size-8 shrink-0 items-center justify-center rounded-lg bg-bg-muted text-fg-muted">{icon}</span>
      {/* 说明至少留 12rem，窄屏上按钮换到下一行，不把说明挤成一列。 */}
      <div className="min-w-[12rem] flex-1">
        <h3 id={id} className="flex flex-wrap items-center gap-2 font-semibold">{title}</h3>
        <p className="mt-0.5 text-xs text-fg-muted">{hint}</p>
      </div>
      {action && <div className="max-sm:w-full max-sm:pl-11">{action}</div>}
    </div>
    {children && <div className="space-y-2 sm:pl-11">{children}</div>}
  </section>
}
