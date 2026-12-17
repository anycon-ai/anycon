import { useId, useState, type ReactNode } from 'react'
import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { Ellipsis, FilePlus2, LayoutTemplate, Lock, Plus, WandSparkles } from 'lucide-react'
import type { FlowSummary } from '@/protocol'
import { useNodes } from '@/stores/nodes'
import { useNodeParam } from '@/lib/nav'
import { cleanHintText } from '@/lib/hint'
import { TwinRulesTabs } from '@/components/TwinRulesTabs'
import { PageHeader } from '@/components/PageHeader'
import { Button } from '@/ui/Button'
import { Chip } from '@/ui/Misc'
import { Menu, MenuContent, MenuItem, MenuTrigger } from '@/ui/Menu'
import { cn } from '@/ui/cn'
import { section } from '../editor/Fields'
import { CheckList, JudgeMissing } from '../Checks'
import { flowName } from '../labels'
import { DeleteFlow, useCopyFlow, useNewFlow, useStarts } from './actions'
import { DraftDialog } from './DraftDialog'
import { NewFlowDialog } from './NewFlowDialog'
import { FlowFacts, useTemplateDescription } from './rows'
import { Settings } from './Settings'
import { syncLibrary, useLibrary, useLibraryNodes } from './store'

/**
 * 流程库：每个节点一块——节点的流程设置、「内置模板」、「我的流程」。
 * 顶栏只有「新建流程」，点开先选起点（模板、一句话起草、空白）。
 */
export function FlowsPage() {
  const { t } = useTranslation()
  const ids = useLibraryNodes()
  const nodes = useNodes(s => s.byId)
  const create = useNewFlow()
  const [choosing, setChoosing] = useState<{ node?: string }>()
  const [draft, setDraft] = useState<string>()
  const online = (id: string) => nodes[id]?.conn === 'ready' && !nodes[id]?.versionMismatch
  const starts = {
    choose: (node?: string) => setChoosing({ node }),
    draft: (node: string) => { setChoosing(undefined); setDraft(node) },
    blank: (node: string) => create(node),
  }
  return <div className="flex min-h-0 flex-1 flex-col">
    <PageHeader root tabs={<TwinRulesTabs current="flows" />} title={t('flows.title')} showNodeStatus={false}
      actions={ids.length ? <Button variant="primary" size="sm" disabled={!ids.some(online)} aria-label={t('flows.new')} onClick={() => starts.choose()}>
        <Plus className="size-4" /><span className="max-md:sr-only">{t('flows.new')}</span>
      </Button> : null} />
    <div className="min-h-0 flex-1 overflow-y-auto bg-bg-subtle">
      <div className="mx-auto max-w-page-medium space-y-10 px-3 py-5 text-sm sm:px-4 md:px-6 md:py-7">
        {!ids.length && <p>{t('flows.unsupported')}</p>}
        {ids.map(node => <NodeLibrary key={node} node={node} showName={ids.length > 1} starts={starts} />)}
      </div>
    </div>
    {choosing && <NewFlowDialog nodes={ids} initial={choosing.node} draft={starts.draft} close={() => setChoosing(undefined)} />}
    {draft && ids.includes(draft) && <DraftDialog node={draft} close={() => setDraft(undefined)} accept={flow => create(draft, flow, true)} />}
  </div>
}

type Starts = { choose: (node?: string) => void; draft: (node: string) => void; blank: (node: string) => void }

function NodeLibrary({ node, showName, starts }: { node: string; showName: boolean; starts: Starts }) {
  const { t } = useTranslation()
  const param = useNodeParam(node)
  const { items, failed, online, entry } = useLibrary(node)
  const { judge } = useStarts(node)
  const [deleting, setDeleting] = useState<FlowSummary>()
  const current = deleting && items?.find(item => item.id === deleting.id)
  const { copy, copying, error } = useCopyFlow(node)
  const describe = useTemplateDescription()
  const base = useId()
  const templates = items?.filter(item => item.builtin)
  const mine = items?.filter(item => !item.builtin)
  const row = 'flex gap-2 border-t border-border px-4 first:border-t-0 hover:bg-bg-hover'
  // 勾了多个节点时节点名是 h2，各段是 h3；只有一个节点时各段就是 h2。
  const level = showName ? 'h3' : 'h2'
  const status = <>
    {failed && <p role="alert">{t('flows.loadFailed')} <Button disabled={!online} onClick={() => void syncLibrary(node)}>{t('todos.retry')}</Button></p>}
    {!failed && online && !items && <p role="status" className="text-fg-muted">{t('common.loading')}</p>}
  </>
  return <section aria-labelledby={showName ? base + '-node' : undefined} className="space-y-6 [overflow-wrap:anywhere]">
    {showName && <h2 id={base + '-node'} className="text-base font-semibold">{cleanHintText(entry?.name) || param}</h2>}
    <div id={'flow-settings-' + node} className="scroll-mt-4 space-y-1 rounded-lg border border-border bg-surface px-4 py-3">
      <Heading level={level} className={section}>{t('flows.nodeSettingsShort')}</Heading>
      {!online && <p role="status">{t('flows.offline')}</p>}
      <Settings node={node} online={online} />
      <CheckList node={node} online={online} />
    </div>
    {status}
    {error && <p role="alert" className="text-danger">{error}</p>}

    {!!templates?.length && <Group level={level} id={base + '-templates'} title={t('flows.template')} hint={t('flows.templateHint')}>
      <ul className="overflow-hidden rounded-lg border border-border bg-surface shadow-xs">
        {templates.map(item => {
          const name = flowName(t, item.id, item.name)
          const text = describe(item.id)
          return <li key={item.id} className={cn(row, 'items-start')}>
            <Link to="/flows/$node/$flow" params={{ node: param, flow: item.id }} className="min-w-0 flex-1 space-y-1 py-3">
              <span className="flex flex-wrap items-center gap-2">
                <span id={base + '-name-' + item.id} className="font-semibold">{name}</span>
                <Chip icon={<Lock aria-hidden className="size-3" />}>{t('flows.readOnly')}</Chip>
              </span>
              {text && <span className="block text-fg-muted">{text}</span>}
              <FlowFacts item={item} />
            </Link>
            <Button size="sm" className="my-3 shrink-0 pointer-coarse:h-11" disabled={!online || !!copying} aria-describedby={base + '-name-' + item.id}
              onClick={() => copy(item.id)}>{t('flows.basedOn')}</Button>
          </li>
        })}
      </ul>
    </Group>}

    {mine && <Group level={level} id={base + '-mine'} title={t('flows.mine')} hint={t('flows.mineHint')}>
      {mine.length ? <ul className="overflow-hidden rounded-lg border border-border bg-surface shadow-xs">
        {mine.map(item => {
          const name = flowName(t, item.id, item.name)
          return <li key={item.id} className={cn(row, 'items-center')}>
            <Link to="/flows/$node/$flow" params={{ node: param, flow: item.id }} className="min-w-0 flex-1 space-y-1 py-3">
              <span className="flex flex-wrap items-center gap-2">
                <span className="font-semibold">{name}</span>
                {!!item.errors?.length && <Chip tone="warning">{t('flows.needsEdit')}</Chip>}
              </span>
              <FlowFacts item={item} />
            </Link>
            <Menu>
              <MenuTrigger asChild><Button variant="ghost" size="icon" aria-label={t('flows.actions', { name })}><Ellipsis className="size-4" /></Button></MenuTrigger>
              <MenuContent align="end">
                <MenuItem disabled={!online || !!copying} onSelect={() => copy(item.id)}>{t('flows.copy')}</MenuItem>
                <MenuItem disabled={!online} danger onSelect={() => setDeleting(item)}>{t('flows.delete')}</MenuItem>
              </MenuContent>
            </Menu>
          </li>
        })}
      </ul> : <div className="space-y-3 rounded-lg border border-dashed border-border-strong px-4 py-5">
        <p>{t('flows.mineEmpty')}</p>
        <div className="flex flex-wrap gap-2">
          <Button size="sm" className="pointer-coarse:h-11" icon={<LayoutTemplate aria-hidden className="size-4" />} disabled={!online} onClick={() => starts.choose(node)}>{t('flows.fromTemplate')}</Button>
          <Button size="sm" className="pointer-coarse:h-11" icon={<WandSparkles aria-hidden className="size-4" />} disabled={!online || !judge} onClick={() => starts.draft(node)}>{t('flows.draftTitle')}</Button>
          <Button size="sm" className="pointer-coarse:h-11" icon={<FilePlus2 aria-hidden className="size-4" />} disabled={!online} onClick={() => starts.blank(node)}>{t('flows.blank')}</Button>
        </div>
        {online && !judge && <JudgeMissing node={node} />}
      </div>}
    </Group>}
    {deleting && <DeleteFlow node={node} id={deleting.id} missing={!!items && !current} name={flowName(t, deleting.id, current?.name ?? deleting.name)} close={() => setDeleting(undefined)} done={() => setDeleting(undefined)} />}
  </section>
}

function Heading({ level, id, className, children }: { level: 'h2' | 'h3'; id?: string; className?: string; children: ReactNode }) {
  const Tag = level
  return <Tag id={id} className={className}>{children}</Tag>
}

function Group({ level, id, title, hint, children }: { level: 'h2' | 'h3'; id: string; title: string; hint: string; children: ReactNode }) {
  return <section aria-labelledby={id} className="space-y-3">
    <div>
      <Heading level={level} id={id} className="text-[0.9375rem] font-semibold">{title}</Heading>
      <p className="mt-0.5 text-xs text-fg-muted">{hint}</p>
    </div>
    {children}
  </section>
}
