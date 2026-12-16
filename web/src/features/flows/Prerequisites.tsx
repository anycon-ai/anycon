import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { Flow, FlowRemoteCheck, MirrorLink } from '@/protocol'
import { cleanHintText } from '@/lib/hint'
import { useNodes } from '@/stores/nodes'
import { Button } from '@/ui/Button'
import { rows } from './model/outline'
import { CommandLine, JudgeMissing, useChecks } from './Checks'
import { issueText } from './model/issues'
import { stepLabel } from './labels'
import { checkNodeName, checkPlaces, placeKey } from './remoteChecks'
import { Select, SelectOption } from '@/ui/Select'

const LOCAL = 'local'

/** 开始运行之前要满足的条件，和放在别的节点上的 `check` 步骤（`checks`，docs/spec/daemon.md § 30.22）。 */
export function usePrerequisites(node: string, flow: Flow | undefined, project: string, online: boolean, rejectedJudge: boolean, links: readonly MirrorLink[] = [], busy = false) {
  const { t } = useTranslation()
  const info = useNodes(s => s.byId[node]?.info)
  const steps = rows(flow?.body ?? []).map(r => r.step)
  const checkSteps = steps.flatMap(s => s.kind === 'check' ? [s] : [])
  const names = new Set(checkSteps.map(s => s.name))
  const judge = steps.some(s => s.kind === 'judge')
  const judgeCalls = flow?.bounds?.max_judge_calls
  const missing = rejectedJudge || (judge && !info?.judge?.flow)
  const read = useChecks(node, online && !!info?.capabilities.flow_routing && names.size > 0 && !!project, project)
  const [picked, setPicked] = useState<Record<string, string>>({})
  const remote = info?.capabilities.flow_remote_check === true
  const placements = checkSteps.map(step => {
    const local = read.checks?.find(c => c.name === step.name && c.project === project)
    const places = remote ? checkPlaces(links, step.name) : []
    // 缺省在本机；本机没有定义时不替人选：选别的节点就是把代码传过去。
    const value = remote ? picked[step.id] ?? (local ? LOCAL : '') : LOCAL
    const chosen = places.find(place => placeKey(place) === value)
    return { step, local, places, value, chosen, ready: value === LOCAL ? !!local : !!chosen?.online }
  })
  const checks: Record<string, FlowRemoteCheck> = Object.fromEntries(placements.flatMap(({ step, chosen }) =>
    chosen ? [[step.id, { node: chosen.node, project: chosen.project }]] : []))
  // 本机的命令行只列还可能在本机跑的那些名字。
  const localNames = [...names].filter(name => placements.some(p => p.step.name === name && !p.chosen))
  const local = localNames.map(name => ({ name, check: read.checks?.find(c => c.name === name && c.project === project) }))
  const choosable = placements.filter(p => p.places.length || (remote && picked[p.step.id] && picked[p.step.id] !== LOCAL))
  return {
    ready: !missing && placements.every(p => p.ready),
    checks,
    content: <>
      {!!judgeCalls && <p className="text-fg-muted">{t('flows.judgeBound', { n: judgeCalls })} {t('flows.judgeDaily', { n: info?.judge?.daily_calls ?? '—' })}</p>}
      {missing && <JudgeMissing node={node} />}
      {flow?.errors?.map((issue, i) => <p key={i} className="text-danger">{issueText(t, issue)}</p>)}
      {flow?.warnings?.map((issue, i) => <p key={i} className="text-warning">{issueText(t, issue)}</p>)}
      {!!names.size && project && online && <div className="space-y-1 rounded-md bg-bg-subtle p-3">
        <h3 className="font-medium">{t('flows.checks')}</h3>
        <p>{t('flows.checkWarning')}</p>
        {read.failed ? <p role="alert">{t('flows.checkFailed')} <Button onClick={read.retry}>{t('todos.retry')}</Button></p>
          : !read.checks ? <p role="status">{t('common.loading')}</p>
          : local.map(({ name, check }) => <p key={name}>{check ? <CommandLine check={check} /> : <span className="text-warning">{t('flows.missingChecks', { names: name })}</span>}</p>)}
        {!!read.checks && local.some(c => !c.check) && <p>{t('flows.checkHelp')} <code>{t('flows.checkCommand')}</code></p>}
        {choosable.map(({ step, local, places, value, chosen }) => {
          const label = t('flows.checkPlace.label', { step: stepLabel(t, flow?.id, step) })
          const valid = value === LOCAL ? !!local : !!chosen
          return <div key={step.id} className="space-y-1 pt-1" data-testid={`flow-check-place-${step.id}`}>
            <label className="block space-y-1">
              <span className="block [overflow-wrap:anywhere]">{label}</span>
              <Select aria-label={label} disabled={busy} value={valid ? value : ''} onValueChange={(next) => setPicked(prev => ({ ...prev, [step.id]: next }))}>
                {!valid && <SelectOption value="" disabled>{t('flows.checkPlace.choose')}</SelectOption>}
                {local && <SelectOption value={LOCAL}>{t('flows.checkPlace.local')}</SelectOption>}
                {places.map(place => <SelectOption key={placeKey(place)} value={placeKey(place)} disabled={!place.online}>
                  {t(place.online ? 'flows.checkPlace.remote' : 'flows.checkPlace.offline', { name: checkNodeName(links, place.node), project: cleanHintText(place.project, 80) })}
                </SelectOption>)}
              </Select>
            </label>
            {chosen?.online && <p className="text-fg-muted">{t('flows.checkPlace.note', { name: checkNodeName(links, chosen.node) })}</p>}
            {value && value !== LOCAL && !chosen?.online && <p className="text-warning">{t('flows.checkPlace.unavailable')}</p>}
          </div>
        })}
      </div>}
    </>,
  }
}
