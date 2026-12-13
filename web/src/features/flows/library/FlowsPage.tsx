import { useEffect, useState } from 'react'
import { Link } from '@tanstack/react-router'
import { useTranslation } from 'react-i18next'
import { Ellipsis, Plus, WandSparkles } from 'lucide-react'
import { METHODS, type Flow, type FlowSummary } from '@/protocol'
import { useNodes } from '@/stores/nodes'
import { rpc } from '@/transport/instance'
import { useNodeParam } from '@/lib/nav'
import { formatDateTime } from '@/lib/format'
import { cleanHintText } from '@/lib/hint'
import { TwinRulesTabs } from '@/components/TwinRulesTabs'
import { PageHeader } from '@/components/PageHeader'
import { Button } from '@/ui/Button'
import { Menu, MenuContent, MenuItem, MenuTrigger } from '@/ui/Menu'
import { Dialog } from '@/ui/Overlay'
import { CheckList } from '../Checks'
import { flowError } from '../errors'
import { flowName, roleLabel } from '../labels'
import { DeleteFlow, useNewFlow } from './actions'
import { DraftDialog } from './DraftDialog'
import { Settings } from './Settings'
import { syncLibrary, useLibrary, useLibraryNodes } from './store'

export function FlowsPage() {
  const { t } = useTranslation()
  const ids = useLibraryNodes()
  const nodes = useNodes(s => s.byId)
  const create = useNewFlow()
  const [pick, setPick] = useState<'new' | 'draft'>()
  const [draft, setDraft] = useState<string>()
  const online = (id: string) => nodes[id]?.conn === 'ready' && !nodes[id]?.versionMismatch
  function start(action: 'new' | 'draft', node?: string) {
    if (!node && ids.length > 1) return setPick(action)
    const id = node ?? ids[0]
    if (!id || !online(id)) return
    setPick(undefined)
    if (action === 'new') create(id)
    else setDraft(id)
  }
  return <div className="flex min-h-0 flex-1 flex-col">
    <PageHeader root tabs={<TwinRulesTabs current="flows" />} title={t('flows.title')} showNodeStatus={false}
      actions={ids.length ? <>
        <Button size="sm" aria-label={t('flows.draftTitle')} disabled={!ids.some(online)} onClick={() => start('draft')}><WandSparkles className="size-4" /><span className="max-md:sr-only">{t('flows.draftTitle')}</span></Button>
        <Button variant="primary" size="sm" disabled={!ids.some(online)} aria-label={t('flows.new')} onClick={() => start('new')}><Plus className="size-4" /><span className="max-md:sr-only">{t('flows.new')}</span></Button>
      </> : null} />
    <div className="min-h-0 flex-1 overflow-y-auto">
      <div className="mx-auto max-w-5xl space-y-6 p-4 text-sm md:p-6">
        {!ids.length && <p>{t('flows.unsupported')}</p>}
        {ids.map(node => <NodeLibrary key={node} node={node} showName={ids.length > 1} />)}
      </div>
    </div>
    {pick && <Dialog open title={t('flows.chooseNode')} closeLabel={t('common.close')} onOpenChange={() => setPick(undefined)}>
      {ids.map(id => <Button className="mb-2 w-full" key={id} disabled={!online(id)} onClick={() => start(pick, id)}>{cleanHintText(nodes[id]?.name) || id.slice(0, 8)}{!online(id) && ' · ' + t('flows.offline')}</Button>)}
    </Dialog>}
    {draft && ids.includes(draft) && <DraftDialog node={draft} close={() => setDraft(undefined)} accept={flow => create(draft, flow, true)} />}
  </div>
}

function NodeLibrary({ node, showName }: { node: string; showName: boolean }) {
  const { t, i18n } = useTranslation()
  const create = useNewFlow()
  const param = useNodeParam(node)
  const { items, failed, online, entry } = useLibrary(node)
  const [deleting, setDeleting] = useState<FlowSummary>()
  const current = deleting && items?.find(item => item.id === deleting.id)
  const [copying, setCopying] = useState<string>()
  const [error, setError] = useState('')
  useEffect(() => {
    if (!copying || !online) return
    let live = true
    void rpc().request<Flow>(node, METHODS.FLOW_GET, { id: copying }).then(
      flow => { if (live) { setCopying(undefined); create(node, flow) } },
      cause => { if (live) { setError(flowError(cause, t)); setCopying(undefined) } },
    )
    return () => { live = false }
  }, [copying, node, online, create, t])
  return <section className="overflow-hidden rounded-lg border border-border bg-surface [overflow-wrap:anywhere]">
    <div id={'flow-settings-' + node} className="scroll-mt-4 space-y-2 bg-bg-subtle px-4 py-3">
      {showName && <h2 className="font-semibold">{cleanHintText(entry?.name) || param}</h2>}
      {!online && <p role="status">{t('flows.offline')}</p>}
      <Settings node={node} online={online} />
      <CheckList node={node} online={online} />
    </div>
    {failed && <p role="alert">{t('flows.loadFailed')} <Button disabled={!online} onClick={() => void syncLibrary(node)}>{t('todos.retry')}</Button></p>}
    {error && <p role="alert" className="text-danger">{error}</p>}
    {!failed && online && !items && <p role="status">{t('common.loading')}</p>}
    {items?.map(item => {
      const name = flowName(t, item.id, item.name)
      return <div key={item.id} className="flex items-center gap-2 border-t border-border px-4 hover:bg-bg-hover">
        <Link to="/flows/$node/$flow" params={{ node: param, flow: item.id }} className="min-w-0 flex-1 space-y-1 py-3">
          <div className="flex flex-wrap items-center gap-2">
            <strong>{name}</strong>
            {item.builtin && <span className="rounded bg-accent-subtle px-2 text-xs text-accent-text">{t('flows.template')}</span>}
            {!!item.errors?.length && <span className="text-warning">{t('flows.needsEdit')}</span>}
          </div>
          <div className="flex flex-wrap gap-x-4 text-xs text-fg-muted">
            <span>{Object.entries(item.roles).map(([key, role]) => roleLabel(t, item.id, key, role.label)).join(' · ')}</span>
            <span>{t('flows.worstCase', { count: item.bounds.max_dispatches })}</span>
            {item.updated_ms > 0 && <span>{formatDateTime(item.updated_ms, i18n.language)}</span>}
          </div>
        </Link>
        <Menu>
          <MenuTrigger asChild><Button variant="ghost" size="icon" aria-label={t('flows.actions', { name })}><Ellipsis className="size-4" /></Button></MenuTrigger>
          <MenuContent align="end">
            <MenuItem disabled={!online || !!copying} onSelect={() => { setError(''); setCopying(item.id) }}>{t('flows.copy')}</MenuItem>
            {!item.builtin && <MenuItem disabled={!online} danger onSelect={() => setDeleting(item)}>{t('flows.delete')}</MenuItem>}
          </MenuContent>
        </Menu>
      </div>
    })}
    {deleting && <DeleteFlow node={node} id={deleting.id} missing={!!items && !current} name={flowName(t, deleting.id, current?.name ?? deleting.name)} close={() => setDeleting(undefined)} done={() => setDeleting(undefined)} />}
  </section>
}
