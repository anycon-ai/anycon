import { useTranslation } from 'react-i18next'
import type { Flow } from '@/protocol'
import { useNodes } from '@/stores/nodes'
import { Button } from '@/ui/Button'
import { rows } from './model/outline'
import { CommandLine, JudgeMissing, useChecks } from './Checks'
import { issueText } from './model/issues'

export function usePrerequisites(node: string, flow: Flow | undefined, project: string, online: boolean, rejectedJudge: boolean) {
  const { t } = useTranslation()
  const info = useNodes(s => s.byId[node]?.info)
  const steps = rows(flow?.body ?? []).map(r => r.step)
  const names = new Set(steps.flatMap(s => s.kind === 'check' ? [s.name] : []))
  const judge = steps.some(s => s.kind === 'judge')
  const judgeCalls = flow?.bounds?.max_judge_calls
  const missing = rejectedJudge || (judge && !info?.judge?.flow)
  const read = useChecks(node, online && !!info?.capabilities.flow_routing && names.size > 0 && !!project, project)
  const checks = [...names].map(name => ({ name, check: read.checks?.find(c => c.name === name && c.project === project) }))
  return {
    ready: !missing && checks.every(c => !!c.check),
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
          : checks.map(({ name, check }) => <p key={name}>{check ? <CommandLine check={check} /> : <span className="text-warning">{t('flows.missingChecks', { names: name })}</span>}</p>)}
        {!!read.checks && checks.some(c => !c.check) && <p>{t('flows.checkHelp')} <code>{t('flows.checkCommand')}</code></p>}
      </div>}
    </>,
  }
}
