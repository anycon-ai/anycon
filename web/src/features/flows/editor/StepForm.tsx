import { useId, useRef } from 'react'
import { useTranslation } from 'react-i18next'
import type { Flow, FlowIssue, FlowOption, FlowResolve } from '@/protocol'
import { Button } from '@/ui/Button'
import { command, useChecks } from '../Checks'
import { roleLabel } from '../labels'
import { candidates } from '../model/candidates'
import { identifier, rows, type Row, type Step } from '../model/outline'
import { Control, Count, group, Identifier, Issues, Problems } from './Fields'
import { Outputs, Values } from './Outputs'
import { Conditions, RefPicker } from './Conditions'

function Options({ options, change }: { options: FlowOption[]; change: (options: FlowOption[]) => void }) {
  const { t } = useTranslation()
  const fresh = useRef(new Set<string>())
  return <>
    {options.map((option, i) => {
      const prefix = 'options[' + i + ']'
      return <div key={i} className={group}>
        <Control label={t('flows.option') + ' ' + (i + 1)} path={prefix + '.label'} value={option.label}
          onChange={label => change(options.with(i, { ...option, label: label || undefined }))}
          onBlur={() => {
            if (option.label && fresh.current.delete(option.value)) {
              change(options.with(i, { ...option, value: identifier(option.label, 'option', options.filter(o => o !== option).map(o => o.value)) }))
            }
          }} />
        <Identifier label={t('flows.value')} value={option.value} path={prefix + '.value'} taken={options.map(o => o.value)} change={value => change(options.with(i, { ...option, value }))} />
        <Button size="sm" onClick={() => change(options.filter((_, j) => j !== i))}>{t('flows.remove')}</Button>
      </div>
    })}
    <Button size="sm" disabled={options.length >= 8} onClick={() => {
      const value = identifier('', 'option', options.map(o => o.value))
      fresh.current.add(value)
      change([...options, { value }])
    }}>{t('flows.addOption')}</Button>
    <Problems path="options" />
  </>
}

export function StepForm({ flow, row, node, online, issues, change, rename, generate, review, parallel = false }: {
  parallel?: boolean; flow: Flow; row: Row; node: string; online: boolean; issues: FlowIssue[]
  change: (step: Step) => void; rename: (id: string) => void; generate: () => void; review: () => void
}) {
  const { t } = useTranslation()
  const list = useId()
  const { step: s, order } = row
  const { checks, failed, retry } = useChecks(node, online && s.kind === 'check')
  const inputs = s.kind === 'agent' || s.kind === 'judge' ? s.inputs ?? [] : []
  const all = rows(flow.body)
  return <Issues value={issues}>
    <div className="min-w-0 space-y-3 text-sm [overflow-wrap:anywhere]">
      <Control label={t('flows.stepTitle')} path="title" value={s.title} onChange={v => change({ ...s, title: v || undefined })} onBlur={generate} />
      {s.kind === 'agent' && <>
        <Control label={t('flows.role')} path="role" value={s.role} onChange={role => change({ ...s, role })}>
          {!Object.hasOwn(flow.roles, s.role) && <option disabled value={s.role}>{s.role || '—'}</option>}
          {Object.entries(flow.roles).map(([id, role]) => <option key={id} value={id}>{roleLabel(t, flow.id, id, role.label)}</option>)}
        </Control>
        <Control label={t('flows.prompt')} path="prompt" bytes={8192} value={s.prompt} onChange={prompt => change({ ...s, prompt })} />
        <Outputs outputs={s.outputs} change={outputs => change({ ...s, outputs })} />
        <label className="flex min-h-9 items-center gap-2"><input type="checkbox" checked={s.changes === 'discard'} onChange={e => change({ ...s, changes: e.target.checked ? 'discard' : 'keep' })} />{t('flows.discard')}</label>
      </>}
      {s.kind === 'judge' && <>
        <Control path="question" label={t('flows.question')} value={s.question} bytes={2048} onChange={question => change({ ...s, question })} hint={t('flows.judgeHint')} />
        <Values values={s.values} change={values => change({ ...s, values })} />
        <Problems path="values" />
      </>}
      {(s.kind === 'agent' || s.kind === 'judge') && <>
        {inputs.map((input, i) => <div key={i} className={group}>
          <RefPicker flow={flow} path={'inputs[' + i + '].ref'} label={t('flows.input')} value={input.ref} options={candidates(flow, order, 'inputs')}
            change={({ ref }) => change({ ...s, inputs: inputs.with(i, { ...input, ref }) })} />
          <Control path={'inputs[' + i + '].label'} label={t('flows.label')} value={input.label} onChange={v => change({ ...s, inputs: inputs.with(i, { ...input, label: v || undefined }) })} />
          <Button size="sm" onClick={() => change({ ...s, inputs: inputs.filter((_, j) => j !== i) })}>{t('flows.remove')}</Button>
        </div>)}
        <Button size="sm" disabled={inputs.length >= 8} onClick={() => change({ ...s, inputs: [...inputs, { ref: { step: '', field: '' } }] })}>{t('flows.addInput')}</Button>
        <Problems path="inputs" />
        <Count path="retries" label={t('flows.retries')} min={0} max={3} value={s.retries ?? 0} change={retries => change({ ...s, retries })} />
      </>}
      {s.kind === 'gate' && <>
        <Control path="form" label={t('flows.form')} value={s.form} onChange={form => {
          if (form === 'review' || form === 'confirm' || form === 'question') change({ ...s, form, of: undefined, options: undefined })
        }}>
          {['confirm', 'review', 'question'].map(form => <option key={form} value={form}>{t(`flows.gate.${form}`)}</option>)}
        </Control>
        {s.form !== 'review' && <Problems path="of" />}
        {s.form !== 'question' && <Problems path="options" />}
        {s.form === 'review' && <RefPicker flow={flow} path="of" label={t('flows.list')} value={s.of} options={candidates(flow, order, 'of')} change={({ ref }) => change({ ...s, of: ref })} />}
        <Control label={t(s.form === 'question' ? 'flows.question' : 'flows.note')} path="note" bytes={1024} value={s.note} onChange={v => change({ ...s, note: v || undefined })} />
        {s.form === 'question' && <Options options={s.options ?? []} change={options => change({ ...s, options })} />}
      </>}
      {s.kind === 'check' && <>
        <Control path="name" label={t('flows.checkName')} value={s.name} list={list} onChange={name => change({ ...s, name })}
          error={!/^[a-z0-9_-]{1,32}$/.test(s.name) ? t('flows.checkFormat') : undefined} />
        <datalist id={list}>{[...Map.groupBy(checks ?? [], c => c.name)].map(([name, defs]) =>
          <option key={name} value={name}>{defs.map(c => c.project).join(', ')} · {command(defs[0]!)}</option>)}</datalist>
        {failed && <Button onClick={retry}>{t('todos.retry')}</Button>}
        <p className="text-fg-muted">{t('flows.checkHint')}</p>
      </>}
      {s.kind === 'map' && <>
        <RefPicker flow={flow} path="over" label={t('flows.list')} value={s.over} options={candidates(flow, order, 'over')}
          change={({ ref, output }) => change({ ...s, over: ref, max: output.type === 'list' ? output.max_items : s.max })} />
        {issues.some(i => i.code === 'ungated_map') && <div className="space-y-1 text-warning">{t('flows.issue.ungated_map')}
          <Button size="sm" disabled={all.length >= 64} onClick={review}>{t('flows.addReview')}</Button></div>}
        {(s.parallel ?? 1) <= 1 && <Problems path="resolve" />}
        <Count path="max" label={t('flows.maxItems')} max={50} value={s.max} change={max => change({ ...s, max })} />
      </>}
      {s.kind === 'map' && parallel && <>
        <Count path="parallel" label={t('flows.parallelCount')} max={8} value={s.parallel ?? 1} change={parallel => change({ ...s, parallel })}
          onBlur={() => {
            if (s.parallel !== 1) return
            const serial = { ...s }
            delete serial.parallel
            delete serial.resolve
            change(serial)
          }} />
        <p className="text-fg-muted">{t('flows.parallelHint')}</p>
      </>}
      {(s.kind === 'parallel' || (s.kind === 'map' && parallel && (s.parallel ?? 1) > 1)) && <>
        {s.kind === 'parallel' && <>
          {s.branches.map((b, i) => <Control key={i} path={'branches[' + i + '].title'} label={t('flows.branchName') + ' ' + (i + 1)} value={b.title}
            onChange={v => change({ ...s, branches: s.branches.with(i, { ...b, title: v || undefined }) })} />)}
          <Problems path="branches" />
          {s.branches.map((_, i) => <Problems key={i} path={'branches[' + i + '].body'} />)}
          <p className="text-fg-muted">{t('flows.parallelHint')}</p>
        </>}
        <Resolve flow={flow} value={s.resolve} change={resolve => change({ ...s, resolve })} />
      </>}
      {s.kind === 'loop' && <>
        <Count path="max" label={t('flows.rounds')} max={20} value={s.max} change={max => change({ ...s, max })} />
        <Conditions flow={flow} order={order} path="until" value={s.until} change={until => change({ ...s, until })} />
      </>}
      {s.kind === 'choice' && <>
        {s.branches.map((b, i) => <div className="space-y-2" key={i}>
          <Control path={'branches[' + i + '].title'} label={t('flows.branchName') + ' ' + (i + 1)} value={b.title} onChange={v => change({ ...s, branches: s.branches.with(i, { ...b, title: v || undefined }) })} />
          <Conditions flow={flow} order={order} path={'branches[' + i + '].when'} value={b.when} change={when => change({ ...s, branches: s.branches.with(i, { ...b, when }) })} />
        </div>)}
        <Problems path="branches" />
      </>}
      <Problems path="body" />
      <details><summary className="cursor-pointer py-2">{t('flows.more')} · {s.id}</summary>
        <Identifier value={s.id} taken={all.map(r => r.step.id)} change={rename} />
      </details>
    </div>
  </Issues>
}

function Resolve({ flow, value, change }: { flow: Flow; value?: FlowResolve | null; change: (value?: FlowResolve) => void }) {
  const { t } = useTranslation()
  return <div className={group}>
    <Control path="resolve" label={t('flows.resolveWhen')} value={value ? 'agent' : 'pause'} onChange={v => change(v === 'agent' ? { role: Object.keys(flow.roles)[0] ?? '' } : undefined)}>
      <option value="pause">{t('flows.resolvePause')}</option>
      <option value="agent">{t('flows.resolveAgent')}</option>
    </Control>
    {value && <>
      <Control path="resolve.role" label={t('flows.role')} value={value.role} onChange={role => change({ ...value, role })}>
        {!Object.hasOwn(flow.roles, value.role) && <option disabled value={value.role}>{value.role || '—'}</option>}
        {Object.entries(flow.roles).map(([id, role]) => <option key={id} value={id}>{roleLabel(t, flow.id, id, role.label)}</option>)}
      </Control>
      <Control path="resolve.prompt" label={t('flows.resolvePrompt')} bytes={8192} value={value.prompt} onChange={prompt => change({ ...value, prompt: prompt || undefined })} />
      <Count path="resolve.retries" label={t('flows.resolveRetries')} min={0} max={3} value={value.retries ?? 0} change={retries => change({ ...value, retries })} />
    </>}
  </div>
}
